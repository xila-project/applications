//! A transfer session through file-backed standard streams: the input holds
//! the requests of a host, the output receives the responses.

#![cfg(all(
    feature = "development_transfer",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use executable::{ExecutableContext, Standard, execute, mount_executables};
use file_system::{AccessFlags, CreateFlags, Flags, Path, Position};
use sha2::{Digest, Sha256};
use task::TaskIdentifier;
use transfer_protocol::{
    EntryKind, Event, FailureCode, LineDecoder, MAXIMUM_LINE, Message, encode_frame,
};
use users::{GroupIdentifier, UserIdentifier};
use virtual_file_system::File;

testing_support::instantiate_global_allocator!();

/// Owned copy of a response, so that the test can keep several of them.
#[derive(Debug, PartialEq, Eq)]
enum Response {
    Welcome { privileged: bool },
    Done,
    Failure(FailureCode, String),
    FileStatistics(EntryKind, u64),
    Entry(String),
    Data(Vec<u8>),
    DataEnd([u8; 32]),
    Exited(i32),
}

fn frames(messages: &[Message<'_>]) -> Vec<u8> {
    let mut bytes = b"log line that is not a frame\r\n".to_vec();
    for message in messages {
        let mut line = [0; MAXIMUM_LINE];
        let length = encode_frame(message, &mut line).unwrap();
        bytes.extend_from_slice(&line[..length]);
    }
    bytes
}

fn responses(output: &[u8]) -> Vec<Response> {
    let mut decoder = LineDecoder::new();
    let mut responses = Vec::new();
    for &byte in output {
        if let Some(Event::Line {
            frame: Some(Ok(message)),
            ..
        }) = decoder.push(byte)
        {
            responses.push(match message {
                Message::Welcome { privileged, .. } => Response::Welcome { privileged },
                Message::Done => Response::Done,
                Message::Failure { code, text } => Response::Failure(code, text.into()),
                Message::FileStatistics { kind, size } => Response::FileStatistics(kind, size),
                Message::Entry { name, .. } => Response::Entry(name.into()),
                Message::Data { data } => Response::Data(data.to_vec()),
                Message::DataEnd { digest } => Response::DataEnd(digest),
                Message::Exited { status } => Response::Exited(status),
                other => panic!("unexpected request in the output: {other:?}"),
            });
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
    context.task_manager.set_user(task, user).await.unwrap();
    let status = execute(
        context,
        "/applications/executables/transfer",
        arguments
            .iter()
            .map(|argument| argument.to_string())
            .collect(),
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .await
        .unwrap();
    let mut output = File::open(file_system, task, "/output", AccessFlags::Read.into())
        .await
        .unwrap();
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes, 256).await.unwrap();
    output.close(file_system).await.unwrap();
    (status, bytes)
}

#[task::test]
async fn a_session_writes_lists_reads_and_removes_a_file() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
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

    // Off by default: no marker, no session.
    let hello = frames(&[Message::Hello { version: 1 }]);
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
        .await
        .unwrap();
    context
        .users_manager
        .add_user(
            guest,
            "transfer_guest",
            guest_group,
            "/users/transfer_guest",
        )
        .await
        .unwrap();
    let input = frames(&[
        Message::WriteBegin {
            path: "/transfer-test/guest",
            size: 0,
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
        Some(&Response::Welcome { privileged: false })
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
            matches!(&answers[1], Response::Failure(FailureCode::Failed, text) if text.contains(".transfer"))
        );
        assert!(matches!(answers[2], Response::FileStatistics(found, _) if found == kind));
        assert_eq!(answers[3], Response::Data(b"original".to_vec()));
        file_system.remove(task, staged).await.unwrap();
    }

    let content: Vec<u8> = (0..1300u32).map(|value| value as u8).collect();
    let digest: [u8; 32] = Sha256::digest(&content).into();
    let input = frames(&[
        Message::Hello { version: 1 },
        Message::WriteBegin {
            path: "/transfer-test/file.bin",
            size: content.len() as u64,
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
        Message::WriteEnd { digest },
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
        },
        Message::WriteData { data: b"x" },
        Message::WriteEnd { digest: [0; 32] },
        Message::Statistics {
            path: "/transfer-test/file.bin",
        },
        Message::Statistics { path: "relative" },
        Message::WriteBegin {
            path: "/transfer-test/../escaped",
            size: 0,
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
        Response::Welcome { privileged: true },
        Response::Welcome { privileged: true },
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
            Response::Exited(0),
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
