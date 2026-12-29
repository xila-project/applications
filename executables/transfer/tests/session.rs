//! A transfer session through file-backed standard streams: the input holds
//! the requests of a host, the output receives the responses.

#![cfg(all(
    feature = "console_management",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use std::{
    collections::VecDeque,
    sync::Mutex,
    task::{Context, Poll},
};

use console_protocol::{
    EntryKind, Event, FailureCode, HashAlgorithm, INTERRUPT, LineDecoder, MAXIMUM_DATA,
    MAXIMUM_LINE, MAXIMUM_PATH, MAXIMUM_TEXT, Message, Services, SessionState, VERSION,
    debugging::Request, encode_frame, property,
};
use drivers_shared::devices::TerminalInputDevice;
use executable::{
    ExecutableContext, ExecutableTrait, Launch, MainFuture, Standard, execute, execute_with,
    is_execute_allowed, mount_executables,
};
use file_system::{
    AccessFlags, CreateFlags, DirectBaseOperations, DirectCharacterDevice, Flags, MemoryDevice,
    MountOperations, Path, Permissions, Position, Size, Special,
    character_device::{GET_TERMINAL_ATTRIBUTES, TerminalAttributes},
};
use sha2::{Digest, Sha256};
use task::TaskIdentifier;
use users::{GroupIdentifier, UserIdentifier};
use virtual_file_system::File;

testing_support::instantiate_global_allocator!();

#[cfg(feature = "development_debugging")]
mod debugging;
mod sign_in;

/// Owned copy of a response, so that the test can keep several of them.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Response {
    Welcome {
        privileged: bool,
        debugging: bool,
    },
    /// A `Welcome` of a session that has no service yet.
    Locked(SessionState),
    Done,
    Property(u8, String),
    Failure(FailureCode, String),
    FileStatistics(EntryKind, u64),
    Entry(String),
    Data(Vec<u8>),
    DataEnd([u8; 32]),
    UnsupportedVersion(u8, u8),
    /// The status, and the size of the output.
    Exited(i32, u32),
    #[cfg(feature = "development_debugging")]
    Screenshot(u16, u16, console_protocol::debugging::PixelFormat),
    #[cfg(feature = "development_debugging")]
    DebugData(Vec<u8>),
}

/// The requests of a host, with the numbers from 1.
fn frames(messages: &[Message<'_>]) -> Vec<u8> {
    let numbered: Vec<_> = (1..).zip(messages.iter().copied()).collect();
    numbered_frames(&numbered)
}

fn numbered_frames(messages: &[(u8, Message<'_>)]) -> Vec<u8> {
    let mut bytes = b"log line that is not a frame\r\n".to_vec();
    for (number, message) in messages {
        let mut line = [0; MAXIMUM_LINE];
        let length = encode_frame(*number, message, &mut line).unwrap();
        bytes.extend_from_slice(&line[..length]);
    }
    bytes
}

fn responses(output: &[u8]) -> Vec<Response> {
    numbered_responses(output)
        .into_iter()
        .map(|(_, response)| response)
        .collect()
}

fn numbered_responses(output: &[u8]) -> Vec<(u8, Response)> {
    let mut decoder = LineDecoder::new();
    let mut responses = Vec::new();
    for &byte in output {
        if let Some(Event::Line {
            frame: Some(Ok(frame)),
            ..
        }) = decoder.push(byte)
        {
            let response = match frame.message.unwrap() {
                Message::Welcome {
                    state,
                    version,
                    services,
                    ..
                } => {
                    assert_eq!(version, VERSION);
                    let Services {
                        file_transfer,
                        debugging,
                    } = services;
                    let signed_in =
                        matches!(state, SessionState::Privileged | SessionState::Unprivileged);
                    assert_eq!(file_transfer, signed_in);
                    if signed_in {
                        Response::Welcome {
                            privileged: state == SessionState::Privileged,
                            debugging,
                        }
                    } else {
                        assert!(!debugging);
                        Response::Locked(state)
                    }
                }
                Message::Done => Response::Done,
                Message::Property { identifier, value } => {
                    Response::Property(identifier, value.into())
                }
                Message::Failure { code, text } => Response::Failure(code, text.into()),
                Message::FileStatistics { kind, size } => Response::FileStatistics(kind, size),
                Message::Entry { name, .. } => Response::Entry(name.into()),
                Message::Data { data } => Response::Data(data.to_vec()),
                Message::DataEnd { algorithm, digest } => {
                    assert_eq!(algorithm, HashAlgorithm::Sha256);
                    Response::DataEnd(digest)
                }
                Message::UnsupportedVersion {
                    minimum_version,
                    maximum_version,
                } => Response::UnsupportedVersion(minimum_version, maximum_version),
                Message::Exited {
                    status,
                    output_size,
                } => Response::Exited(status, output_size),
                #[cfg(feature = "development_debugging")]
                Message::DebugResponse(console_protocol::debugging::Response::Screenshot(
                    screenshot,
                )) => Response::Screenshot(screenshot.width, screenshot.height, screenshot.format),
                #[cfg(feature = "development_debugging")]
                Message::DebugResponse(console_protocol::debugging::Response::Data(data)) => {
                    Response::DebugData(data.to_vec())
                }
                other => panic!("unexpected request in the output: {other:?}"),
            };
            responses.push((frame.number, response));
        }
    }
    responses
}

/// Run `transfer` with `arguments` and `input` as standard input. Returns the
/// exit status and the standard output.
async fn transfer(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    arguments: &[&str],
    input: &[u8],
) -> (isize, Vec<u8>) {
    transfer_as(context, task, UserIdentifier::ROOT, arguments, input).await
}

async fn transfer_as(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    arguments: &[&str],
    input: &[u8],
) -> (isize, Vec<u8>) {
    transfer_with(context, task, user, None, arguments, input).await
}

/// Like [`transfer_as`], with `identity` as the user of the `transfer` task
/// when it differs from `user`, the one of the invoking task.
async fn transfer_with(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    identity: Option<UserIdentifier>,
    arguments: &[&str],
    input: &[u8],
) -> (isize, Vec<u8>) {
    let file_system = context.virtual_file_system;
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let mut input_file = File::open(file_system, task, "/input", flags)
        .await
        .unwrap();
    input_file.write(input).await.unwrap();
    input_file.flush().await.unwrap();
    input_file.set_position(&Position::Start(0)).await.unwrap();
    let output = File::open(file_system, task, "/output", flags)
        .await
        .unwrap();
    let errors = File::open(file_system, task, "/errors", flags)
        .await
        .unwrap();
    let standard = Standard::new(context, input_file, output, errors);
    context.task_manager.set_user(task, user).unwrap();
    let launch = identity.map_or_else(Launch::default, |user| {
        Launch::default().with_identity(user, GroupIdentifier::ROOT)
    });
    let status = execute_with(
        context,
        "/applications/executables/transfer",
        arguments
            .iter()
            .map(|argument| argument.to_string())
            .collect(),
        standard,
        None,
        launch,
    )
    .await
    .unwrap()
    .join()
    .await;
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    let mut output = File::open(file_system, task, "/output", AccessFlags::Read.into())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes, 256).await.unwrap();
    output.close(file_system).await.unwrap();
    (status, bytes)
}

async fn initialize() -> (&'static ExecutableContext, TaskIdentifier) {
    let context = testing::initialize(false, false).await.context;
    let task = context.task_manager.get_current_task_identifier().await;
    mount(context, task).await;
    (context, task)
}

/// Create the directories of the tests and mount the executable.
async fn mount(context: &'static ExecutableContext, task: TaskIdentifier) {
    let file_system = context.virtual_file_system;
    for directory in ["/configuration", "/configuration/system", "/transfer-test"] {
        let _ = file_system.create_directory(task, &directory).await;
    }
    mount_executables!(
        context,
        file_system,
        task,
        &[(
            &"/applications/executables/transfer",
            transfer_application::TransferExecutable
        )]
    )
    .await
    .unwrap();
}

#[task::test]
async fn a_transfer_session_rejects_debugging_requests() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let input = frames(&[Message::DebugRequest(Request::Screenshot), Message::End]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;

    assert_eq!(status, 0);
    let answers = responses(&output);
    // With the feature, a missing debugging marker is a denied permission.
    let expected = if cfg!(feature = "development_debugging") {
        FailureCode::PermissionDenied
    } else {
        FailureCode::InvalidRequest
    };
    assert!(matches!(
        answers.as_slice(),
        [
            Response::Welcome {
                privileged: true,
                debugging: false
            },
            Response::Failure(code, _),
            Response::Done
        ] if *code == expected
    ));
}

#[task::test]
async fn a_session_writes_lists_reads_and_removes_a_file() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;

    // Off by default: no marker, no session.
    let hello = frames(&[Message::Hello {
        minimum_version: VERSION,
        maximum_version: VERSION,
    }]);
    let (status, output) = transfer(context, task, &["serve"], &hello).await;
    assert_ne!(status, 0);
    assert!(responses(&output).is_empty());

    file_system
        .create_symlink(
            task,
            Path::from_str("/transfer-test/marker-target"),
            Path::from_str(transfer_application::MARKER_PATH),
        )
        .await
        .unwrap();
    let (status, _) = transfer(context, task, &["enable"], b"").await;
    assert_ne!(status, 0);
    assert!(matches!(
        file_system
            .get_statistics_for_task(task, &"/transfer-test/marker-target")
            .await,
        Err(io_error::Kind::NotFound)
    ));
    let (status, _) = transfer(context, task, &["disable"], b"").await;
    assert_eq!(status, 0);
    let (status, _) = transfer(context, task, &["enable"], b"").await;
    assert_eq!(status, 0);
    let (status, _) = transfer(context, task, &["enable"], b"").await;
    assert_eq!(status, 0);

    let guest = UserIdentifier::new(263);
    let guest_group = GroupIdentifier::new(263);
    context
        .users_manager
        .add_group(guest_group, "transfer_guest", &[guest])
        .unwrap();
    context
        .users_manager
        .add_user(
            guest,
            "transfer_guest",
            guest_group,
            "/users/transfer_guest",
        )
        .unwrap();
    let input = frames(&[
        Message::WriteBegin {
            path: "/transfer-test/guest",
            size: 0,
            mode: None,
        },
        Message::Remove {
            path: "/transfer-test",
        },
        Message::Run {
            path: "transfer",
            arguments: "disable",
        },
        Message::End,
    ]);
    let (status, output) = transfer_as(context, task, guest, &["serve"], &input).await;
    assert_eq!(status, 0);
    assert_eq!(
        responses(&output)
            .iter()
            .filter_map(|response| match response {
                Response::Failure(code, _) => Some(*code),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [FailureCode::PermissionDenied; 3],
    );
    assert_eq!(
        responses(&output).first(),
        Some(&Response::Welcome {
            privileged: false,
            debugging: false
        })
    );
    assert!(matches!(
        file_system
            .get_link_statistics_for_task(task, &"/transfer-test/guest.transfer")
            .await,
        Err(io_error::Kind::NotFound)
    ));

    let staged = Path::from_str("/transfer-test/file.bin.transfer");
    let target = Path::from_str("/transfer-test/file.bin");
    let begin = Message::WriteBegin {
        path: target.as_str(),
        size: 0,
        mode: None,
    };
    let flags = Flags::new(
        AccessFlags::Write,
        Some(CreateFlags::CREATE_EXCLUSIVE),
        None,
    );
    let mut existing = File::open(file_system, task, target, flags).await.unwrap();
    existing.write(b"original").await.unwrap();
    existing.close(file_system).await.unwrap();

    let mut staged_file = File::open(file_system, task, staged, flags).await.unwrap();
    staged_file.write(b"interrupted").await.unwrap();
    staged_file.close(file_system).await.unwrap();
    for kind in [EntryKind::File, EntryKind::SymbolicLink] {
        if kind == EntryKind::SymbolicLink {
            file_system
                .create_symlink(task, target, staged)
                .await
                .unwrap();
        }
        let input = frames(&[
            begin,
            Message::Statistics {
                path: staged.as_str(),
            },
            Message::Read {
                path: target.as_str(),
            },
            Message::End,
        ]);
        let (status, output) = transfer(context, task, &["serve"], &input).await;
        assert_eq!(status, 0);
        let answers = responses(&output);
        assert!(
            matches!(&answers[1], Response::Failure(FailureCode::Failed, text) if text.contains("rm /transfer-test/file.bin.transfer"))
        );
        assert!(matches!(answers[2], Response::FileStatistics(found, _) if found == kind));
        assert_eq!(answers[3], Response::Data(b"original".to_vec()));
        file_system.remove(task, staged).await.unwrap();
    }

    let content: Vec<u8> = (0..1300u32).map(|value| value as u8).collect();
    let digest: [u8; 32] = Sha256::digest(&content).into();
    let input = frames(&[
        Message::Hello {
            minimum_version: VERSION - 1,
            maximum_version: VERSION + 1,
        },
        Message::Hello {
            minimum_version: VERSION + 1,
            maximum_version: VERSION + 2,
        },
        Message::WriteBegin {
            path: "/transfer-test/file.bin",
            size: content.len() as u64,
            mode: None,
        },
        Message::WriteData {
            data: &content[..512],
        },
        Message::WriteData {
            data: &content[512..1024],
        },
        Message::WriteData {
            data: &content[1024..],
        },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest,
        },
        Message::Statistics {
            path: "/transfer-test/file.bin",
        },
        Message::List {
            path: "/transfer-test",
        },
        Message::Read {
            path: "/transfer-test/file.bin",
        },
        // A wrong digest leaves the existing file unchanged.
        Message::WriteBegin {
            path: "/transfer-test/file.bin",
            size: 1,
            mode: None,
        },
        Message::WriteData { data: b"x" },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: [0; 32],
        },
        Message::Statistics {
            path: "/transfer-test/file.bin",
        },
        Message::Statistics { path: "relative" },
        Message::WriteBegin {
            path: "/transfer-test/../escaped",
            size: 0,
            mode: None,
        },
        Message::Run {
            path: "..",
            arguments: "",
        },
        Message::Run {
            path: "transfer",
            arguments: "status",
        },
        Message::Remove {
            path: "/transfer-test/file.bin",
        },
        Message::Statistics {
            path: "/transfer-test/file.bin",
        },
        Message::End,
        // After the end, the responder reads nothing more.
        Message::Remove {
            path: "/transfer-test",
        },
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);

    let mut data = Vec::new();
    let mut expected = vec![
        Response::Welcome {
            privileged: true,
            debugging: false,
        },
        Response::Welcome {
            privileged: true,
            debugging: false,
        },
        Response::UnsupportedVersion(VERSION, VERSION),
        Response::Done,
        Response::Done,
        Response::Done,
        Response::Done,
        Response::Done,
        Response::FileStatistics(EntryKind::File, 1300),
        Response::Entry("file.bin".into()),
        Response::Done,
    ];
    let mut responses = responses(&output).into_iter();
    for response in expected.drain(..) {
        assert_eq!(responses.next(), Some(response));
    }
    for response in responses.by_ref() {
        match response {
            Response::Data(bytes) => data.extend_from_slice(&bytes),
            Response::DataEnd(end) => {
                assert_eq!(end, digest);
                break;
            }
            other => panic!("unexpected response while reading: {other:?}"),
        }
    }
    assert_eq!(data, content);
    assert_eq!(
        responses
            .map(|response| match response {
                Response::Failure(code, _) => Response::Failure(code, String::new()),
                response => response,
            })
            .collect::<Vec<_>>(),
        vec![
            Response::Done,
            Response::Done,
            Response::Failure(FailureCode::DigestMismatch, String::new()),
            Response::FileStatistics(EntryKind::File, 1300),
            Response::Failure(FailureCode::InvalidRequest, String::new()),
            Response::Failure(FailureCode::InvalidRequest, String::new()),
            Response::Failure(FailureCode::InvalidRequest, String::new()),
            Response::Done,
            Response::Data(b"enabled\n".to_vec()),
            Response::Exited(0, 8),
            Response::Done,
            Response::Failure(FailureCode::NotFound, String::new()),
            Response::Done,
        ]
    );
    assert!(
        file_system
            .get_statistics_for_task(task, &"/transfer-test/file.bin.transfer")
            .await
            .is_err(),
        "a failed write leaves no temporary file"
    );
    assert!(
        file_system
            .get_statistics_for_task(task, &"/transfer-test")
            .await
            .is_ok(),
        "requests after the end are not answered"
    );

    let input = frames(&[
        Message::WriteBegin {
            path: target.as_str(),
            size: 2,
            mode: None,
        },
        Message::WriteData { data: b"x" },
    ]);
    let (status, _) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    for path in [target, staged] {
        assert!(matches!(
            file_system.get_link_statistics_for_task(task, &path).await,
            Err(io_error::Kind::NotFound)
        ));
    }

    let (status, _) = transfer(context, task, &["disable"], b"").await;
    assert_eq!(status, 0);
    let (status, _) = transfer(context, task, &["serve"], &hello).await;
    assert_ne!(status, 0);
}

#[task::test]
async fn describe_names_the_firmware_and_leaves_out_values_that_it_does_not_have() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let input = frames(&[Message::Describe, Message::End]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;

    assert_eq!(status, 0);
    let answers = responses(&output);
    let [
        Response::Welcome { .. },
        properties @ ..,
        Response::Done,
        Response::Done,
    ] = answers.as_slice()
    else {
        panic!("unexpected answers: {answers:?}");
    };
    let value = |wanted| {
        properties.iter().find_map(|property| match property {
            Response::Property(identifier, value) if *identifier == wanted => Some(value.as_str()),
            _ => None,
        })
    };
    // The version of Core, not the one of this crate.
    let version = xila::about::get_version_string();
    assert_eq!(value(property::VERSION), Some(version));
    assert!(
        value(property::TARGET)
            .unwrap()
            .contains(std::env::consts::ARCH)
    );
    assert_eq!(
        value(property::LOCALE),
        Some(option_env!("EMBEDDED_I18N_LOCALE").unwrap_or("en"))
    );
    // `mise run test:workspace` sets the variables of these four values.
    assert_eq!(value(property::BOARD), option_env!("XILA_BOARD"));
    assert_eq!(value(property::COMMIT), xila::about::get_commit());
    assert_eq!(value(property::BUILD_DATE), xila::about::get_build_date());
    assert_eq!(
        value(property::FLASH_LAYOUT),
        option_env!("XILA_FLASH_LAYOUT")
    );
    let size = |identifier| value(identifier).map(|value| value.parse::<u64>().unwrap());
    let (total, free) = (size(property::STORAGE_SIZE), size(property::STORAGE_FREE));
    assert_eq!(total.is_some(), cfg!(feature = "volume_statistics"));
    assert_eq!(free.is_some(), total.is_some());
    assert!(free <= total);
}

/// The host sends each request three times, as after two lost answers.
#[task::test]
async fn a_repeated_request_has_one_effect_and_the_same_answer() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let path = "/transfer-test/repeated";
    let requests = [
        Message::WriteBegin {
            path,
            size: 5,
            mode: None,
        },
        Message::WriteData { data: b"abc" },
        Message::WriteData { data: b"de" },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: Sha256::digest(b"abcde").into(),
        },
        Message::Remove { path },
        Message::Remove { path },
        Message::Run {
            path: "transfer",
            arguments: "disable",
        },
    ];
    let input: Vec<_> = (7..)
        .zip(requests)
        .flat_map(|request| [request; 3])
        .collect();
    let (_, output) = transfer(context, task, &["serve"], &numbered_frames(&input)).await;
    let answers = numbered_responses(&output);
    assert!(matches!(
        answers[0],
        (console_protocol::NO_REQUEST, Response::Welcome { .. })
    ));
    let done: Vec<_> = (7..12)
        .flat_map(|number| [(); 3].map(|()| (number, Response::Done)))
        .collect();
    assert_eq!(answers[1..16], done);
    assert!(matches!(
        answers[16],
        (12, Response::Failure(FailureCode::NotFound, _))
    ));
    assert_eq!(answers[17], answers[16]);
    assert_eq!(answers[18], answers[16]);
    // The repeat of `Run` gets the last frame of the answer. The program did not
    // run again.
    assert_eq!(
        answers[19..],
        [
            (13, Response::Done),
            (13, Response::Exited(0, 0)),
            (13, Response::Exited(0, 0)),
            (13, Response::Exited(0, 0)),
        ]
    );
}

/// A second host starts with the numbers of the first one. Its first request
/// must not get the answer that the responder kept for the first host.
#[task::test]
async fn hello_replaces_the_number_that_the_responder_keeps() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let file_system = context.virtual_file_system;
    let paths = ["/transfer-test/first", "/transfer-test/second"];
    for path in paths {
        File::write_to_path(file_system, task, path, b"")
            .await
            .unwrap();
    }
    let hello = Message::Hello {
        minimum_version: VERSION,
        maximum_version: VERSION,
    };
    let input = numbered_frames(&[
        (1, hello),
        (2, Message::Remove { path: paths[0] }),
        (1, hello),
        (2, Message::Remove { path: paths[1] }),
    ]);
    let (_, output) = transfer(context, task, &["serve"], &input).await;
    assert!(matches!(
        numbered_responses(&output)[1..],
        [
            (1, Response::Welcome { .. }),
            (2, Response::Done),
            (1, Response::Welcome { .. }),
            (2, Response::Done),
        ]
    ));
    for path in paths {
        assert!(matches!(
            file_system.get_link_statistics_for_task(task, &path).await,
            Err(io_error::Kind::NotFound)
        ));
    }
}

/// No host sends the number 0. The responder refuses such a request: the upload
/// stays open, and the last request does not run again. The refusal replaces
/// only the kept frame.
#[task::test]
async fn a_request_with_the_number_zero_does_no_operation() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let path = "/transfer-test/zero";
    let begin = Message::WriteBegin {
        path,
        size: 1,
        mode: None,
    };
    let data = Message::WriteData { data: b"x" };
    let end = Message::WriteEnd {
        algorithm: HashAlgorithm::Sha256,
        digest: Sha256::digest(b"x").into(),
    };
    let zero = (console_protocol::NO_REQUEST, Message::Remove { path });
    let input = numbered_frames(&[zero, (1, begin), (2, data), zero, (2, data), (3, end)]);
    let (_, output) = transfer(context, task, &["serve"], &input).await;
    let answers = numbered_responses(&output);
    let refused = (
        console_protocol::NO_REQUEST,
        Response::Failure(FailureCode::InvalidRequest, "Unexpected message".into()),
    );
    assert_eq!(answers[1], refused);
    assert_eq!(answers[2..4], [(1, Response::Done), (2, Response::Done)]);
    // The refusal also replaced the kept frame, so the repeat gets it.
    assert_eq!(answers[4..6], [refused.clone(), refused]);
    // A second effect of the data would exceed the size of the file.
    assert_eq!(answers[6..], [(3, Response::Done)]);
}

/// A host that waits for the next part of a file sends `Hello` to keep the session.
#[task::test]
async fn hello_does_not_close_an_open_write() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let path = "/transfer-test/paused";
    let hello = Message::Hello {
        minimum_version: VERSION,
        maximum_version: VERSION,
    };
    let input = frames(&[
        Message::WriteBegin {
            path,
            size: 5,
            mode: None,
        },
        hello,
        Message::WriteData { data: b"abc" },
        hello,
        Message::WriteData { data: b"de" },
        hello,
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: Sha256::digest(b"abcde").into(),
        },
        Message::Read { path },
    ]);
    let (_, output) = transfer(context, task, &["serve"], &input).await;
    assert!(responses(&output).contains(&Response::Data(b"abcde".to_vec())));
}

#[task::test]
async fn hello_is_never_a_repeat() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let hello = Message::Hello {
        minimum_version: VERSION,
        maximum_version: VERSION,
    };
    let path = "/transfer-test";
    // A new host starts with the number of the last request.
    let input = numbered_frames(&[(1, Message::Statistics { path }), (1, hello), (1, hello)]);
    let (_, output) = transfer(context, task, &["serve"], &input).await;
    assert!(matches!(
        numbered_responses(&output)[1..],
        [
            (1, Response::FileStatistics(EntryKind::Directory, _)),
            (1, Response::Welcome { .. }),
            (1, Response::Welcome { .. }),
        ]
    ));
}

#[task::test]
async fn an_unknown_request_has_an_answer_and_a_damaged_frame_has_none() {
    let (context, task) = initialize().await;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    // The number 9 and the kind 0x7F, with a correct checksum. No Rust type can
    // encode it.
    let mut input = b"~XCCX8bxaFQ\n".to_vec();
    // The same frame with another checksum.
    input.extend(b"~XCCX8bxaFA\n");
    input.extend(numbered_frames(&[
        // The console sends an answer back.
        (9, Message::Done),
        (
            10,
            Message::Authenticate {
                user_name: "root",
                password: console_protocol::Password(""),
            },
        ),
        // A request without a number has no effect.
        (console_protocol::NO_REQUEST, Message::End),
        (11, Message::End),
    ]));
    let (status, output) = transfer(context, task, &["serve"], &input).await;

    assert_eq!(status, 0);
    let answers = numbered_responses(&output);
    assert!(
        matches!(
            answers[..],
            [
                (0, Response::Welcome { .. }),
                (9, Response::Failure(FailureCode::InvalidRequest, _)),
                // The user signed in before the session.
                (10, Response::Failure(FailureCode::PermissionDenied, _)),
                (0, Response::Failure(FailureCode::InvalidRequest, _)),
                (11, Response::Done),
            ]
        ),
        "{answers:?}"
    );
}

#[task::test]
async fn the_switch_rejects_an_untrusted_owner_or_mode() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    let marker = transfer_application::MARKER_PATH;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    file_system
        .set_ownership(task, marker, Some(UserIdentifier::new(263)), None)
        .await
        .unwrap();
    let input = frames(&[Message::End]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_ne!(status, 0);
    assert!(responses(&output).is_empty());

    file_system
        .set_ownership(task, marker, Some(UserIdentifier::ROOT), None)
        .await
        .unwrap();
    for mode in [0o664, 0o646] {
        file_system
            .set_permissions(task, marker, Permissions::from_octal(mode).unwrap())
            .await
            .unwrap();
        let (status, output) = transfer(context, task, &["serve"], &input).await;
        assert_ne!(status, 0);
        assert!(responses(&output).is_empty());
    }
}

#[task::test]
async fn a_write_applies_or_preserves_permissions_and_keeps_the_owner() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let owner = UserIdentifier::new(263);
    let group = GroupIdentifier::new(264);
    let data = b"replacement";
    let digest = Sha256::digest(data).into();
    // Name, mode of the existing file, mode from the host, expected mode.
    for (name, old_mode, given_mode, new_mode) in [
        ("private", Some(0o600), None, 0o600),
        // A host that replaces a program sends no mode: it stays executable.
        ("program", Some(0o755), None, 0o755),
        ("special", Some(0o7755), None, 0o755),
        ("new", None, None, 0o644),
        ("new-program", None, Some(0o755), 0o755),
        ("new-read-only", None, Some(0o444), 0o444),
        ("replaced-program", Some(0o600), Some(0o755), 0o755),
        ("replaced-special", Some(0o7755), Some(0o700), 0o700),
    ] {
        let path = format!("/transfer-test/{name}");
        if let Some(mode) = old_mode {
            let flags = Flags::new(
                AccessFlags::Write,
                Some(CreateFlags::CREATE_EXCLUSIVE),
                None,
            );
            let mut permissions = Permissions::from_octal(mode & 0o777).unwrap();
            if mode & 0o7000 != 0 {
                permissions = permissions.set_special(Special::all());
            }
            let file = file_system
                .open_with_permissions(&path.as_str(), flags, task, permissions)
                .await
                .unwrap();
            file.close(file_system).await.unwrap();
            file_system
                .set_ownership(task, path.as_str(), Some(owner), Some(group))
                .await
                .unwrap();
        }
        let input = frames(&[
            Message::WriteBegin {
                path: &path,
                size: data.len() as u64,
                mode: given_mode,
            },
            Message::WriteData { data },
            Message::WriteEnd {
                algorithm: HashAlgorithm::Sha256,
                digest,
            },
            Message::End,
        ]);
        let (status, output) = transfer(context, task, &["serve"], &input).await;
        assert_eq!(status, 0);
        assert_eq!(
            responses(&output),
            [
                Response::Welcome {
                    privileged: true,
                    debugging: false
                },
                Response::Done,
                Response::Done,
                Response::Done,
                Response::Done
            ]
        );
        let statistics = file_system
            .get_link_statistics_for_task(task, &path.as_str())
            .await
            .unwrap();
        let ownership = if old_mode.is_some() {
            (owner, group)
        } else {
            (UserIdentifier::ROOT, GroupIdentifier::ROOT)
        };
        assert_eq!((statistics.user, statistics.group), ownership);
        assert_eq!(statistics.permissions.as_u16(), new_mode, "{name}");
        // The same rule as `execute` uses.
        assert_eq!(
            is_execute_allowed(context.users_manager, &statistics, statistics.user).await,
            new_mode & 0o100 != 0,
            "{name}"
        );
    }
}

#[task::test]
async fn root_keeps_the_target_when_the_staging_path_cannot_be_chowned_safely() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    file_system
        .set_permissions(
            task,
            "/transfer-test",
            Permissions::from_octal(0o777).unwrap(),
        )
        .await
        .unwrap();
    let target = "/transfer-test/owned";
    let owner = UserIdentifier::new(263);
    let flags = Flags::new(
        AccessFlags::Write,
        Some(CreateFlags::CREATE_EXCLUSIVE),
        None,
    );
    let mut existing = File::open(file_system, task, target, flags).await.unwrap();
    existing.write(b"original").await.unwrap();
    existing.close(file_system).await.unwrap();
    file_system
        .set_ownership(task, target, Some(owner), None)
        .await
        .unwrap();

    let input = frames(&[
        Message::WriteBegin {
            path: target,
            size: 0,
            mode: None,
        },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: Sha256::digest([]).into(),
        },
        Message::Read { path: target },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    let answers = responses(&output);
    assert!(
        matches!(&answers[1], Response::Failure(FailureCode::PermissionDenied, text) if text.contains("keep the file owner")),
        "WriteBegin must refuse the write and name the reason: {answers:?}"
    );
    assert!(matches!(
        answers[2],
        Response::Failure(FailureCode::InvalidRequest, _)
    ));
    assert_eq!(answers[3], Response::Data(b"original".to_vec()));
    assert!(matches!(
        file_system
            .get_link_statistics_for_task(task, &"/transfer-test/owned.transfer")
            .await,
        Err(io_error::Kind::NotFound)
    ));
}

#[task::test]
async fn root_refuses_to_keep_the_owner_through_a_symbolic_link_before_the_data() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    file_system
        .create_directory(task, &"/transfer-test/real")
        .await
        .unwrap();
    file_system
        .create_symlink(
            task,
            Path::from_str("/transfer-test/real"),
            Path::from_str("/transfer-test/link"),
        )
        .await
        .unwrap();
    let real = "/transfer-test/real/owned";
    File::write_to_path(file_system, task, real, b"original")
        .await
        .unwrap();
    file_system
        .set_ownership(task, real, Some(UserIdentifier::new(263)), None)
        .await
        .unwrap();

    let input = frames(&[
        Message::WriteBegin {
            path: "/transfer-test/link/owned",
            size: 1,
            mode: None,
        },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    let answers = responses(&output);
    assert!(
        matches!(
            answers[1],
            Response::Failure(FailureCode::PermissionDenied, _)
        ),
        "{answers:?}"
    );
    assert!(matches!(
        file_system
            .get_link_statistics_for_task(task, &"/transfer-test/real/owned.transfer")
            .await,
        Err(io_error::Kind::NotFound)
    ));
}

#[task::test]
async fn the_staging_file_has_the_mode_of_the_target_before_the_data() {
    assert_eq!(staged_mode(None).await, 0o600);
}

#[task::test]
async fn the_staging_file_has_the_mode_of_the_host_before_the_data() {
    assert_eq!(staged_mode(Some(0o750)).await, 0o750);
}

/// Start a write over a file of mode 0o600 and return the mode of the staging
/// file before the host sends data.
async fn staged_mode(mode: Option<u16>) -> u16 {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let target = "/transfer-test/private";
    File::write_to_path(file_system, task, target, b"original")
        .await
        .unwrap();
    file_system
        .set_permissions(task, target, Permissions::from_octal(0o600).unwrap())
        .await
        .unwrap();

    let console = OpenConsole(Box::leak(Box::default()));
    console.0.lock().unwrap().input = frames(&[Message::WriteBegin {
        path: target,
        size: 1,
        mode,
    }])
    .into();
    let console_path = "/transfer-test/open-console";
    file_system
        .mount_character_device(task, console_path, console)
        .await
        .unwrap();
    let open = |access: AccessFlags| File::open(file_system, task, console_path, access.into());
    let standard = Standard::new(
        context,
        open(AccessFlags::Read).await.unwrap(),
        open(AccessFlags::Write).await.unwrap(),
        File::open(file_system, task, "/errors", AccessFlags::Write.into())
            .await
            .unwrap(),
    );
    let handle = execute(
        context,
        "/applications/executables/transfer",
        vec!["serve".into()],
        standard,
        None,
    )
    .await
    .unwrap();
    // The greeting and the answer to `WriteBegin`.
    for _ in 0..1000 {
        if responses(&console.0.lock().unwrap().output).len() >= 2 {
            break;
        }
        task::sleep(core::time::Duration::from_millis(1)).await;
    }
    assert_eq!(
        responses(&console.0.lock().unwrap().output).get(1),
        Some(&Response::Done)
    );
    let staged = file_system
        .get_link_statistics_for_task(task, &"/transfer-test/private.transfer")
        .await
        .unwrap();
    assert_eq!(staged.size, 0);

    console
        .0
        .lock()
        .unwrap()
        .input
        .extend(numbered_frames(&[(2, Message::End)]));
    assert_eq!(handle.join().await, 0);
    staged.permissions.as_u16()
}

/// A console that stays open: it has no result while it has no input, so that
/// the test can inspect the device in the middle of a session.
#[derive(Clone, Copy)]
struct OpenConsole(&'static Mutex<DownloadState>);

impl DirectBaseOperations for OpenConsole {
    fn read(
        &self,
        context: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<io_error::Result<usize>> {
        let mut state = self.0.lock().unwrap();
        let count = state.input.len().min(buffer.len());
        for (byte, value) in buffer.iter_mut().zip(state.input.drain(..count)) {
            *byte = value;
        }
        if count == 0 {
            context.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(Ok(count))
        }
    }

    fn write(&self, _: &mut Context<'_>, buffer: &[u8], _: Size) -> Poll<io_error::Result<usize>> {
        let mut state = self.0.lock().unwrap();
        if state.is_broken {
            return Poll::Ready(Err(io_error::Kind::InputOutput));
        }
        state.output.extend_from_slice(buffer);
        Poll::Ready(Ok(buffer.len()))
    }
}

impl MountOperations for OpenConsole {}
impl DirectCharacterDevice for OpenConsole {}

#[task::test]
async fn read_rejects_devices_pipes_and_directories() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let pipe = "/transfer-test/pipe";
    file_system
        .create_named_pipe(&pipe, 32, task)
        .await
        .unwrap();
    let character_device = "/transfer-test/character-device";
    file_system
        .mount_character_device(task, character_device, TerminalBytes::default())
        .await
        .unwrap();
    let input = frames(&[
        Message::Read { path: pipe },
        Message::Read {
            path: character_device,
        },
        Message::Read {
            path: "/transfer-test",
        },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    let answers = responses(&output);
    assert_eq!(answers.len(), 5);
    for answer in &answers[1..4] {
        assert_eq!(
            *answer,
            Response::Failure(
                FailureCode::InvalidRequest,
                "Only regular files can be read".into()
            )
        );
    }
    assert_eq!(answers[4], Response::Done);
}

#[task::test]
async fn a_full_storage_has_its_own_failure_code() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let small = little_fs::FileSystem::new_format(
        MemoryDevice::<512>::new_static(1024 * 32),
        little_fs::Options::new(256),
    )
    .unwrap();
    file_system
        .mount_file_system(small, "/transfer-test", task)
        .await
        .unwrap();
    let data = [7; MAXIMUM_DATA];
    let blocks = 128;
    let mut messages = vec![Message::WriteBegin {
        path: "/transfer-test/large",
        size: (blocks * MAXIMUM_DATA) as u64,
        mode: None,
    }];
    messages.extend((0..blocks).map(|_| Message::WriteData { data: &data }));
    messages.extend([
        Message::List {
            path: "/transfer-test",
        },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &frames(&messages)).await;
    assert_eq!(status, 0);
    let answers = responses(&output);
    let codes: Vec<_> = answers
        .iter()
        .filter_map(|answer| match answer {
            Response::Failure(code, _) => Some(*code),
            _ => None,
        })
        .collect();
    assert_eq!(codes[0], FailureCode::NoSpace);
    // The write is over: the requests after it are out of order.
    assert!(codes.len() > 1);
    assert!(
        codes[1..]
            .iter()
            .all(|code| *code == FailureCode::InvalidRequest)
    );
    // The partial file is removed.
    assert!(
        !answers
            .iter()
            .any(|answer| matches!(answer, Response::Entry(name) if name.starts_with("large")))
    );
}

#[task::test]
async fn list_marks_long_names_and_continues() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    file_system
        .mount_file_system(
            memory_file_system::FileSystem::new(),
            Path::from_str("/transfer-test"),
            task,
        )
        .await
        .unwrap();
    let long = format!("{}é-tail", "a".repeat(MAXIMUM_TEXT - 4));
    for name in [&long, "other"] {
        let path = format!("/transfer-test/{name}");
        file_system
            .create_directory(task, &path.as_str())
            .await
            .unwrap();
    }
    let input = frames(&[
        Message::List {
            path: "/transfer-test",
        },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    assert_eq!(
        responses(&output),
        [
            Response::Welcome {
                privileged: true,
                debugging: false
            },
            Response::Entry(format!("{}...", "a".repeat(MAXIMUM_TEXT - 4))),
            Response::Entry("other".into()),
            Response::Done,
            Response::Done,
        ]
    );
}

#[task::test]
async fn long_staging_recovery_commands_fit_in_console_output() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let prefix = "/transfer-test/";
    let path = format!(
        "{prefix}{}'$name",
        "a".repeat(MAXIMUM_PATH - prefix.len() - 6)
    );
    let staged = format!("{path}.transfer");
    let flags = Flags::new(
        AccessFlags::Write,
        Some(CreateFlags::CREATE_EXCLUSIVE),
        None,
    );
    let file = File::open(file_system, task, staged.as_str(), flags)
        .await
        .unwrap();
    file.close(file_system).await.unwrap();
    let input = frames(&[
        Message::WriteBegin {
            path: &path,
            size: 0,
            mode: None,
        },
        Message::End,
    ]);
    let (status, output) = transfer(context, task, &["serve"], &input).await;
    assert_eq!(status, 0);
    let command = format!(
        "rm {prefix}{}\\'\\$name.transfer",
        "a".repeat(MAXIMUM_PATH - prefix.len() - 6)
    );
    assert!(String::from_utf8_lossy(&output).contains(&command));
    let answers = responses(&output);
    assert!(matches!(
        answers[1],
        Response::Failure(FailureCode::Failed, _)
    ));
    assert_eq!(answers[2], Response::Done);
}

#[derive(Default)]
struct TerminalBytes {
    input: Mutex<VecDeque<u8>>,
    echo: Option<&'static Mutex<Vec<u8>>>,
}

impl DirectBaseOperations for TerminalBytes {
    fn read(
        &self,
        _: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<io_error::Result<usize>> {
        let mut input = self.input.lock().unwrap();
        let count = input.len().min(buffer.len());
        for (byte, value) in buffer.iter_mut().zip(input.drain(..count)) {
            *byte = value;
        }
        Poll::Ready(Ok(count))
    }

    fn write(&self, _: &mut Context<'_>, buffer: &[u8], _: Size) -> Poll<io_error::Result<usize>> {
        if let Some(echo) = self.echo {
            echo.lock().unwrap().extend_from_slice(buffer);
        }
        Poll::Ready(Ok(buffer.len()))
    }
}

impl MountOperations for TerminalBytes {}
impl DirectCharacterDevice for TerminalBytes {}

#[derive(Default)]
struct DownloadState {
    input: VecDeque<u8>,
    output: Vec<u8>,
    interrupted: bool,
    /// Each write to the console fails.
    is_broken: bool,
}

#[derive(Clone, Copy)]
struct DownloadConsole(&'static Mutex<DownloadState>);

impl DirectBaseOperations for DownloadConsole {
    fn read(
        &self,
        _: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<io_error::Result<usize>> {
        let mut state = self.0.lock().unwrap();
        let count = state.input.len().min(buffer.len());
        for (byte, value) in buffer.iter_mut().zip(state.input.drain(..count)) {
            *byte = value;
        }
        // Like the board consoles, an empty console has no result yet.
        if count == 0 {
            Poll::Pending
        } else {
            Poll::Ready(Ok(count))
        }
    }

    fn write(&self, _: &mut Context<'_>, buffer: &[u8], _: Size) -> Poll<io_error::Result<usize>> {
        let mut state = self.0.lock().unwrap();
        state.output.extend_from_slice(buffer);
        if !state.interrupted
            && matches!(
                responses(&state.output).last(),
                Some(Response::Data(_) | Response::Entry(_))
            )
        {
            state.input.push_back(INTERRUPT);
            state.interrupted = true;
        }
        Poll::Ready(Ok(buffer.len()))
    }
}

impl MountOperations for DownloadConsole {
    fn unmount(&self) -> io_error::Result<()> {
        Ok(())
    }
}
impl DirectCharacterDevice for DownloadConsole {}

#[task::test]
async fn control_c_stops_a_directory_list_after_the_first_entry() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    let directory = "/transfer-test/list";
    file_system
        .create_directory(task, &directory)
        .await
        .unwrap();
    for name in ["first", "second", "third"] {
        File::write_to_path(
            file_system,
            task,
            format!("{directory}/{name}").as_str(),
            b"",
        )
        .await
        .unwrap();
    }

    let console = DownloadConsole(Box::leak(Box::default()));
    console.0.lock().unwrap().input = frames(&[Message::List { path: directory }]).into();
    let terminal_path = "/transfer-test/list-terminal";
    let output_path = "/transfer-test/list-output";
    file_system
        .mount_character_device(
            task,
            terminal_path,
            TerminalInputDevice::new(console, console),
        )
        .await
        .unwrap();
    file_system
        .mount_character_device(task, output_path, console)
        .await
        .unwrap();
    let standard = Standard::new(
        context,
        File::open(file_system, task, terminal_path, AccessFlags::Read.into())
            .await
            .unwrap(),
        File::open(file_system, task, output_path, AccessFlags::Write.into())
            .await
            .unwrap(),
        File::open(file_system, task, "/errors", AccessFlags::Write.into())
            .await
            .unwrap(),
    );
    let status = execute(
        context,
        "/applications/executables/transfer",
        vec!["serve".into()],
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    assert_eq!(status, 0);
    let answers = responses(&console.0.lock().unwrap().output);
    assert!(
        matches!(
            answers.as_slice(),
            [Response::Welcome { .. }, Response::Entry(_)]
        ),
        "a stopped list must omit the other entries and the final answer: {answers:?}"
    );
    file_system.unmount(terminal_path, false).await.unwrap();
    file_system.unmount(output_path, false).await.unwrap();
}

#[task::test]
async fn control_c_stops_a_download_after_the_first_data_frame() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);

    let path = "/transfer-test/download";
    let contents = [42; 3 * MAXIMUM_DATA];
    File::write_to_path(file_system, task, path, &contents)
        .await
        .unwrap();
    // The mounted devices need a console with a static lifetime.
    let console = DownloadConsole(Box::leak(Box::default()));
    console.0.lock().unwrap().input = frames(&[Message::Read { path }]).into();
    let terminal_path = "/transfer-test/download-terminal";
    let output_path = "/transfer-test/download-output";
    file_system
        .mount_character_device(
            task,
            terminal_path,
            TerminalInputDevice::new(console, console),
        )
        .await
        .unwrap();
    file_system
        .mount_character_device(task, output_path, console)
        .await
        .unwrap();
    let mut terminal = File::open(file_system, task, terminal_path, AccessFlags::Read.into())
        .await
        .unwrap();
    let standard = Standard::new(
        context,
        terminal.duplicate().await.unwrap(),
        File::open(file_system, task, output_path, AccessFlags::Write.into())
            .await
            .unwrap(),
        File::open(file_system, task, "/errors", AccessFlags::Write.into())
            .await
            .unwrap(),
    );
    let status = execute(
        context,
        "/applications/executables/transfer",
        vec!["serve".into()],
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    assert_eq!(status, 0);
    let answers = responses(&console.0.lock().unwrap().output);
    assert_eq!(
        answers.len(),
        2,
        "a stopped download must omit the final digest"
    );
    assert_eq!(
        answers,
        [
            Response::Welcome {
                privileged: true,
                debugging: false,
            },
            Response::Data(contents[..MAXIMUM_DATA].to_vec()),
        ]
    );
    assert_eq!(
        terminal
            .control(GET_TERMINAL_ATTRIBUTES, &())
            .await
            .unwrap(),
        TerminalAttributes::INTERACTIVE
    );
    console.0.lock().unwrap().input.extend(b"pwd\n");
    let mut command = [0; 8];
    let count = terminal.read(&mut command).await.unwrap();
    assert_eq!(&command[..count], b"pwd\n");
    terminal.close(file_system).await.unwrap();
    file_system.unmount(terminal_path, false).await.unwrap();
    file_system.unmount(output_path, false).await.unwrap();
}

const TERMINAL: &str = "/transfer-test/terminal";

/// The terminal of the session is not in raw mode while a program runs. It can
/// thus change Control+C to an interrupt.
struct TerminalProbe;

impl ExecutableTrait for TerminalProbe {
    fn main(standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let context = standard.context;
            let task = context.task_manager.get_current_task_identifier().await;
            let access = AccessFlags::Read.into();
            let mut terminal = File::open(context.virtual_file_system, task, TERMINAL, access)
                .await
                .unwrap();
            assert_eq!(
                terminal
                    .control(GET_TERMINAL_ATTRIBUTES, &())
                    .await
                    .unwrap(),
                TerminalAttributes::INTERACTIVE
            );
            Ok(())
        })
    }
}

#[cfg(feature = "terminal-interrupt")]
#[allow(clippy::disallowed_types, reason = "host-only test")]
static WAITS_FOR_INTERRUPT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Runs until its own task receives an interrupt.
#[cfg(feature = "terminal-interrupt")]
struct WaitForInterrupt;

#[cfg(feature = "terminal-interrupt")]
impl ExecutableTrait for WaitForInterrupt {
    fn main(standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let tasks = standard.context.task_manager;
            let task = tasks.get_current_task_identifier().await;
            WAITS_FOR_INTERRUPT.store(true, std::sync::atomic::Ordering::Relaxed);
            while !tasks.termination_requested(task) {
                task::sleep(core::time::Duration::from_millis(1)).await;
            }
            Err(core::num::NonZeroUsize::new(130).unwrap())
        })
    }
}

#[cfg(feature = "terminal-interrupt")]
#[task::test]
async fn control_c_stops_a_running_program_and_ends_the_session() {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };

    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    let tasks = context.task_manager;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    mount_executables!(
        context,
        file_system,
        task,
        &[(&"/applications/executables/wait", WaitForInterrupt)]
    )
    .await
    .unwrap();
    let input = frames(&[
        Message::Run {
            path: "wait",
            arguments: "",
        },
        // The session ends, so the responder does not answer this request.
        Message::Statistics {
            path: "/transfer-test",
        },
    ]);
    File::write_to_path(file_system, task, "/input", &input)
        .await
        .unwrap();
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let mut output = File::open(file_system, task, "/output", flags)
        .await
        .unwrap();
    let standard = Standard::new(
        context,
        File::open(file_system, task, "/input", AccessFlags::Read.into())
            .await
            .unwrap(),
        output.duplicate().await.unwrap(),
        File::open(file_system, task, "/errors", flags)
            .await
            .unwrap(),
    );
    // This task has the role of the shell that the console selected.
    let session = execute_with(
        context,
        "/applications/executables/transfer",
        vec!["serve".into()],
        standard,
        None,
        Launch::default().with_parent_interrupts(),
    )
    .await
    .unwrap();
    let interrupt = async {
        while !WAITS_FOR_INTERRUPT.load(std::sync::atomic::Ordering::Relaxed) {
            task::yield_now().await;
        }
        let generation = tasks.authority(task).unwrap().generation();
        core::future::poll_fn(|context| Poll::Ready(tasks.foreground_task(context, generation)))
            .await
            .unwrap()
            .interrupt()
            .unwrap();
    };
    let result = select(
        join(session.join(), interrupt),
        task::Manager::sleep(core::time::Duration::from_secs(5)),
    )
    .await;
    assert!(
        matches!(result, Either::First((0, ()))),
        "the program or the session did not stop"
    );

    output.set_position(&Position::Start(0)).await.unwrap();
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes, 256).await.unwrap();
    assert_eq!(
        responses(&bytes),
        [
            Response::Welcome {
                privileged: true,
                debugging: false,
            },
            Response::Done,
            Response::Exited(-130, 0),
        ]
    );
    output.close(file_system).await.unwrap();
}

#[task::test]
async fn a_real_terminal_accepts_full_frames_and_restores_its_attributes() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    mount_executables!(
        context,
        file_system,
        task,
        &[(&"/applications/executables/terminal-probe", TerminalProbe)]
    )
    .await
    .unwrap();
    let data = [0x03; MAXIMUM_DATA];
    let path = "/transfer-test/complete";
    let interrupted = "/transfer-test/interrupted";
    let mut input = frames(&[
        Message::WriteBegin {
            path,
            size: data.len() as u64,
            mode: None,
        },
        Message::WriteData { data: &data },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: Sha256::digest(data).into(),
        },
        Message::Run {
            path: "missing-program",
            arguments: "",
        },
        // It is not executable.
        Message::Run {
            path,
            arguments: "",
        },
        Message::Run {
            path: "terminal-probe",
            arguments: "",
        },
        Message::WriteBegin {
            path: interrupted,
            size: 1,
            mode: None,
        },
    ]);
    input.push(3);
    input.extend(frames(&[Message::End]));
    let echo: &'static Mutex<Vec<u8>> = Box::leak(Box::new(Mutex::new(Vec::new())));
    let raw_output = TerminalBytes {
        echo: Some(echo),
        ..TerminalBytes::default()
    };
    let terminal = TerminalInputDevice::new(
        TerminalBytes {
            input: Mutex::new(input.into()),
            ..TerminalBytes::default()
        },
        raw_output,
    );
    file_system
        .mount_character_device(task, TERMINAL, terminal)
        .await
        .unwrap();
    let mut terminal = File::open(file_system, task, TERMINAL, AccessFlags::READ_WRITE.into())
        .await
        .unwrap();
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let mut output = File::open(file_system, task, "/transfer-test/output", flags)
        .await
        .unwrap();
    let errors = File::open(file_system, task, "/transfer-test/errors", flags)
        .await
        .unwrap();
    for failure in [true, false] {
        let stream = if failure {
            File::open(
                file_system,
                task,
                "/transfer-test/output",
                AccessFlags::Read.into(),
            )
            .await
            .unwrap()
        } else {
            output.duplicate().await.unwrap()
        };
        let standard = Standard::new(
            context,
            terminal.duplicate().await.unwrap(),
            stream,
            errors.duplicate().await.unwrap(),
        );
        let status = execute(
            context,
            "/applications/executables/transfer",
            vec!["serve".into()],
            standard,
            None,
        )
        .await
        .unwrap()
        .join()
        .await;
        assert_eq!(status == 0, !failure);
        assert_eq!(
            terminal
                .control(GET_TERMINAL_ATTRIBUTES, &())
                .await
                .unwrap(),
            TerminalAttributes::INTERACTIVE
        );
    }
    assert!(echo.lock().unwrap().is_empty());
    output.set_position(&Position::Start(0)).await.unwrap();
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes, 256).await.unwrap();
    let mut answers = responses(&bytes);
    assert!(matches!(
        answers.remove(4),
        Response::Failure(FailureCode::NotFound, text) if text.contains("missing-program")
    ));
    assert!(matches!(
        answers.remove(4),
        Response::Failure(FailureCode::PermissionDenied, _)
    ));
    assert_eq!(
        answers,
        [
            Response::Welcome {
                privileged: true,
                debugging: false
            },
            Response::Done,
            Response::Done,
            Response::Done,
            Response::Done,
            Response::Exited(0, 0),
            Response::Done,
        ]
    );
    let mut completed = File::open(file_system, task, path, AccessFlags::Read.into())
        .await
        .unwrap();
    let mut uploaded = Vec::new();
    completed
        .read_to_end(&mut uploaded, MAXIMUM_DATA)
        .await
        .unwrap();
    assert_eq!(uploaded, data);
    assert!(matches!(
        file_system
            .get_link_statistics_for_task(task, &format!("{interrupted}.transfer").as_str())
            .await,
        Err(io_error::Kind::NotFound)
    ));
    completed.close(file_system).await.unwrap();
    errors.close(file_system).await.unwrap();
    output.close(file_system).await.unwrap();
    terminal.close(file_system).await.unwrap();
}
