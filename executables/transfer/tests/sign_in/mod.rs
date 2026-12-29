//! A session that the login shell starts for the `Hello` of a host.

use super::*;
use console_protocol::{NO_REQUEST, Password};
use std::time::{Duration, Instant};

const HELLO: Message<'static> = Message::Hello {
    minimum_version: VERSION,
    maximum_version: VERSION,
};
const PRIVILEGED: Response = Response::Welcome {
    privileged: true,
    debugging: false,
};
const UNPRIVILEGED: Response = Response::Welcome {
    privileged: false,
    debugging: false,
};
const RECORDS: &str = "/system/accounts/users";

/// A host with an open console.
struct Host {
    console: OpenConsole,
    handle: task::JoinHandle<isize>,
    number: u8,
    seen: usize,
}

impl Host {
    /// Start the responder as the login shell does: `task` is root, and it gives
    /// the frame of the `Hello` with the number 9.
    async fn connect(context: &'static ExecutableContext, task: TaskIdentifier) -> Self {
        let mut line = [0; MAXIMUM_LINE];
        let length = encode_frame(9, &HELLO, &mut line).unwrap();
        let hello = std::str::from_utf8(&line[..length - 1]).unwrap();
        Self::start(context, task, vec!["sign-in".into(), hello.into()], 9).await
    }

    /// Start `transfer` as root on a new console. `number` is the number of its
    /// first answer.
    async fn start(
        context: &'static ExecutableContext,
        task: TaskIdentifier,
        arguments: Vec<String>,
        number: u8,
    ) -> Self {
        let file_system = context.virtual_file_system;
        let console = OpenConsole(Box::leak(Box::default()));
        // Each console has its own address, and thus its own path.
        let path = format!("/transfer-test/console-{:p}", console.0);
        let path = Path::from_str(&path);
        file_system
            .mount_character_device(task, path, console)
            .await
            .unwrap();
        let open = |access: AccessFlags| File::open(file_system, task, path, access.into());
        let standard = Standard::new(
            context,
            open(AccessFlags::Read).await.unwrap(),
            open(AccessFlags::Write).await.unwrap(),
            open(AccessFlags::Write).await.unwrap(),
        );
        let handle = execute_with(
            context,
            "/applications/executables/transfer",
            arguments,
            standard,
            None,
            Launch::default().with_identity(UserIdentifier::ROOT, GroupIdentifier::ROOT),
        )
        .await
        .unwrap();
        Self {
            console,
            handle,
            number,
            seen: 0,
        }
    }

    /// The frames that the test has not seen, up to the last one of an answer.
    async fn answer(&mut self) -> Vec<Response> {
        let start = Instant::now();
        loop {
            let answers = numbered_responses(&self.console.0.lock().unwrap().output);
            let new = &answers[self.seen..];
            if new.last().is_some_and(|(_, answer)| {
                !matches!(answer, Response::Property(..) | Response::Data(_))
            }) {
                assert!(new.iter().all(|(number, _)| *number == self.number));
                self.seen = answers.len();
                return new.iter().map(|(_, answer)| answer.clone()).collect();
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no answer");
            task::sleep(Duration::from_millis(1)).await;
        }
    }

    fn write(&self, bytes: impl IntoIterator<Item = u8>) {
        self.console.0.lock().unwrap().input.extend(bytes);
    }

    async fn request(&mut self, message: Message<'_>) -> Response {
        self.number += 1;
        self.write(numbered_frames(&[(self.number, message)]));
        self.answer().await.pop().unwrap()
    }

    /// Run a program, and return its output and its status.
    async fn run(&mut self, message: Message<'_>) -> (String, i32) {
        self.number += 1;
        self.write(numbered_frames(&[(self.number, message)]));
        let mut answers = self.answer().await;
        while !matches!(answers.last(), Some(Response::Exited(..))) {
            answers.extend(self.answer().await);
        }
        let Some(Response::Exited(status, output_size)) = answers.pop() else {
            unreachable!()
        };
        assert_eq!(answers.remove(0), Response::Done);
        let output = answers.into_iter().flat_map(|answer| match answer {
            Response::Data(data) => data,
            other => panic!("unexpected answer: {other:?}"),
        });
        let output = String::from_utf8(output.collect()).unwrap();
        assert_eq!(output_size as usize, output.len());
        (output, status)
    }

    async fn sign_in(&mut self, user_name: &str, password: &str) -> Response {
        let password = Password(password);
        self.request(Message::Authenticate {
            user_name,
            password,
        })
        .await
    }

    /// All frames of the answer.
    async fn describe(&mut self) -> Vec<Response> {
        self.number += 1;
        self.write(numbered_frames(&[(self.number, Message::Describe)]));
        self.answer().await
    }

    async fn end(mut self) {
        assert_eq!(self.request(Message::End).await, Response::Done);
        assert_eq!(self.handle.join().await, 0);
    }

    /// The host sends nothing more. Return the time to the end of the session.
    async fn silence(self) -> Duration {
        let start = Instant::now();
        assert_eq!(self.handle.join().await, 0);
        start.elapsed()
    }
}

fn authentication_context(
    context: &ExecutableContext,
    task: TaskIdentifier,
) -> authentication::Context<'static> {
    authentication::Context {
        virtual_file_system: context.virtual_file_system,
        task_manager: context.task_manager,
        users_manager: context.users_manager,
        task,
    }
}

/// `initialize`, with the marker file and the ordinary account `guest`.
async fn initialize_accounts() -> (&'static ExecutableContext, TaskIdentifier) {
    let (context, task) = initialize().await;
    shell_authentication::reset_for_tests();
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);
    authentication::user::create_user(
        &authentication_context(context, task),
        "guest",
        testing::administrator_password(),
        None,
    )
    .await
    .unwrap();
    (context, task)
}

/// `initialize`, without an account.
async fn initialize_without_account() -> (&'static ExecutableContext, TaskIdentifier) {
    let context = testing::initialize(false, false).await.context;
    let task = context.task_manager.get_current_task_identifier().await;
    for path in [
        "/system/accounts/users/administrator",
        "/users/administrator",
    ] {
        context
            .virtual_file_system
            .remove(task, path)
            .await
            .unwrap();
    }
    let users = Box::leak(Box::new(users::Manager::new()));
    users
        .add_group(
            users::names::SUDO_GROUP_IDENTIFIER,
            users::names::SUDO_GROUP_NAME,
            &[],
        )
        .unwrap();
    let context = Box::leak(Box::new(ExecutableContext::new(
        context.task_manager,
        users,
        context.virtual_file_system,
        context.time_manager,
    )));
    mount(context, task).await;
    (context, task)
}

fn code(response: &Response) -> FailureCode {
    match response {
        Response::Failure(code, _) => *code,
        other => panic!("not a failure: {other:?}"),
    }
}

/// Requests that need a signed-in session. All use the same file.
fn management_requests(path: &str) -> [Message<'_>; 9] {
    [
        Message::Statistics { path },
        Message::List { path: "/" },
        Message::Read { path },
        Message::WriteBegin {
            path,
            size: 1,
            mode: None,
        },
        Message::WriteData { data: b"x" },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: [0; 32],
        },
        Message::Remove { path },
        Message::Run {
            path: "transfer",
            arguments: "disable",
        },
        Message::DebugRequest(Request::Resolution),
    ]
}

/// The task and its parent are root, and this gives no right to the host.
#[task::test]
async fn a_host_has_no_right_before_the_sign_in() {
    let (context, task) = initialize_accounts().await;
    let file_system = context.virtual_file_system;
    let path = "/transfer-test/file";
    File::write_to_path(file_system, task, path, b"content")
        .await
        .unwrap();
    let mut host = Host::connect(context, task).await;
    // The first answer has the number of the `Hello` that the shell received.
    let locked = Response::Locked(SessionState::SignInRequired);
    assert_eq!(host.answer().await, std::slice::from_ref(&locked));

    for request in management_requests(path)
        .into_iter()
        .chain([Message::Enable])
    {
        let answer = host.request(request).await;
        assert_eq!(code(&answer), FailureCode::PermissionDenied, "{request:?}");
    }
    assert_eq!(host.request(HELLO).await, locked);
    host.end().await;

    let mut content = Vec::new();
    File::read_from_path(file_system, task, path, &mut content)
        .await
        .unwrap();
    assert_eq!(content, b"content");
    assert_eq!(
        transfer(context, task, &["status"], b"").await.1,
        b"enabled\n"
    );
}

#[task::test]
async fn describe_gives_the_storage_and_the_user_only_after_the_sign_in() {
    let (context, task) = initialize_accounts().await;
    let storage = cfg!(feature = "volume_statistics");
    // A member of `sudo` has a session of root.
    for (account, user) in [("administrator", "root"), ("guest", "guest")] {
        let mut host = Host::connect(context, task).await;
        host.answer().await;
        for (user, storage) in [(None, false), (Some(user), storage)] {
            let answers = host.describe().await;
            let value = |wanted| {
                answers.iter().find_map(|answer| match answer {
                    Response::Property(identifier, value) if *identifier == wanted => {
                        Some(value.as_str())
                    }
                    _ => None,
                })
            };
            assert!(value(property::VERSION).is_some());
            let format = xila_version::STORAGE_FORMAT.to_string();
            assert_eq!(value(property::STORAGE_FORMAT), Some(format.as_str()));
            assert_eq!(value(property::USER_NAME), user);
            for identifier in [property::STORAGE_SIZE, property::STORAGE_FREE] {
                assert_eq!(value(identifier).is_some(), storage);
            }
            if user.is_none() {
                assert!(!format!("{answers:?}").contains(account));
                host.sign_in(account, testing::administrator_password())
                    .await;
            }
        }
        host.end().await;
    }
}

#[task::test]
async fn a_member_of_sudo_gets_a_privileged_session() {
    let (context, task) = initialize_accounts().await;
    let password = testing::administrator_password();
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    // A session does not check another password.
    let answer = host.sign_in("administrator", password).await;
    assert_eq!(code(&answer), FailureCode::PermissionDenied);
    let answer = host
        .request(Message::CreateFirstAccount {
            user_name: "other",
            password: Password(password),
        })
        .await;
    assert_eq!(code(&answer), FailureCode::PermissionDenied);
    assert_eq!(host.request(HELLO).await, PRIVILEGED);

    let path = "/transfer-test/written";
    let requests = [
        Message::WriteBegin {
            path,
            size: 1,
            mode: None,
        },
        Message::WriteData { data: b"x" },
        Message::WriteEnd {
            algorithm: HashAlgorithm::Sha256,
            digest: Sha256::digest(b"x").into(),
        },
        Message::Remove { path },
    ];
    for request in requests {
        assert_eq!(host.request(request).await, Response::Done);
    }
    host.end().await;
}

#[task::test]
async fn another_user_reads_with_their_own_identity_and_cannot_write() {
    let (context, task) = initialize_accounts().await;
    let file_system = context.virtual_file_system;
    let (public, private) = ("/transfer-test/public", "/transfer-test/private");
    for (path, mode) in [(public, 0o644), (private, 0o600)] {
        File::write_to_path(file_system, task, path, b"content")
            .await
            .unwrap();
        file_system
            .set_permissions(task, path, Permissions::from_octal(mode).unwrap())
            .await
            .unwrap();
    }
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    assert_eq!(
        host.sign_in("guest", testing::administrator_password())
            .await,
        UNPRIVILEGED
    );
    // The task was root before the sign-in. The file system checks the user, so only
    // this check sees a group of root that stays.
    let (tasks, users) = (context.task_manager, context.users_manager);
    let session = *tasks.get_children(task).unwrap().last().unwrap();
    let user = users.get_user_identifier("guest").unwrap();
    assert_eq!(tasks.get_user(session).unwrap(), user);
    assert_eq!(
        tasks.get_group(session).unwrap(),
        users.get_user_primary_group(user).unwrap()
    );
    let read = |path| Message::Read { path };
    assert!(matches!(
        host.request(read(public)).await,
        Response::DataEnd(_)
    ));
    let record = "/system/accounts/users/administrator";
    for request in [
        read(private),
        read(record),
        Message::WriteBegin {
            path: public,
            size: 1,
            mode: None,
        },
        Message::Remove { path: public },
        Message::Run {
            path: "transfer",
            arguments: "disable",
        },
        Message::Enable,
    ] {
        let answer = host.request(request).await;
        assert_eq!(code(&answer), FailureCode::PermissionDenied, "{request:?}");
    }
    host.end().await;
}

#[task::test]
async fn a_session_without_the_marker_can_only_describe_and_enable() {
    let (context, task) = initialize_accounts().await;
    let password = testing::administrator_password();
    assert_eq!(transfer(context, task, &["disable"], b"").await.0, 0);
    let disabled = Response::Locked(SessionState::Disabled);
    for (user_name, enables) in [("guest", false), ("administrator", true)] {
        let mut host = Host::connect(context, task).await;
        host.answer().await;
        let public = host.describe().await;
        assert_eq!(host.sign_in(user_name, password).await, disabled);
        // The answer does not show the user or that they are signed in.
        assert_eq!(host.describe().await, public);
        for request in management_requests("/transfer-test/file") {
            let answer = host.request(request).await;
            assert_eq!(code(&answer), FailureCode::PermissionDenied, "{request:?}");
        }
        // No request in the message of a failed check: these have a password.
        let password = Password(password);
        for request in [
            Message::Authenticate {
                user_name: "administrator",
                password,
            },
            Message::CreateFirstAccount {
                user_name: "first",
                password,
            },
        ] {
            let answer = host.request(request).await;
            assert_eq!(code(&answer), FailureCode::PermissionDenied);
        }
        assert_eq!(host.request(HELLO).await, disabled);
        let answer = host.request(Message::Enable).await;
        let status = transfer(context, task, &["status"], b"").await.1;
        if enables {
            assert_eq!(answer, PRIVILEGED);
            assert_eq!(status, b"enabled\n");
        } else {
            assert_eq!(code(&answer), FailureCode::PermissionDenied);
            assert_eq!(status, b"disabled\n");
        }
        host.end().await;
    }
}

/// A refusal must not show which account exists, also after the retry limit.
#[task::test]
async fn four_attempts_have_the_same_answers_for_each_account() {
    let (context, task) = initialize_accounts().await;
    let accounts = authentication_context(context, task);
    for (name, hash) in [("disabled", "!"), ("passwordless", "")] {
        let user = authentication::user::create_user(
            &accounts,
            name,
            testing::administrator_password(),
            None,
        )
        .await
        .unwrap();
        let group = context.users_manager.get_user_primary_group(user).unwrap();
        let record = format!(
            r#"{{"version":1,"identifier":{},"name":"{name}","primary_group":{},"home":"/users/{name}","hash":"{hash}","salt":""}}"#,
            user.as_u16(),
            group.as_u16()
        );
        File::write_to_path(
            context.virtual_file_system,
            task,
            format!("{RECORDS}/{name}").as_str(),
            record.as_bytes(),
        )
        .await
        .unwrap();
    }
    let wrong = format!("{}-wrong", testing::administrator_password());
    // Each refusal takes one second, so the hosts work at the same time.
    let attempts = async |name: &str| {
        let mut host = Host::connect(context, task).await;
        host.answer().await;
        let mut answers = Vec::new();
        for _ in 0..4 {
            answers.push(host.sign_in(name, &wrong).await);
        }
        host.end().await;
        answers
    };
    let answers = embassy_futures::join::join4(
        attempts("administrator"),
        attempts("absent"),
        attempts("disabled"),
        attempts("passwordless"),
    )
    .await;
    let answers = [answers.0, answers.1, answers.2, answers.3].concat();
    assert_eq!(code(&answers[0]), FailureCode::AuthenticationFailed);
    assert_eq!(answers.len(), 16);
    assert!(answers.iter().all(|answer| *answer == answers[0]));

    // The fourth attempt is over the limit, which is the one of the login in the
    // shell.
    let password = testing::administrator_password();
    assert!(matches!(
        shell_authentication::authenticate_login(
            &accounts,
            context.time_manager,
            "administrator",
            password
        )
        .await,
        Err(shell_authentication::LoginError::Wait)
    ));
}

/// The same number is the same attempt.
#[task::test]
async fn a_repeated_sign_in_is_one_attempt() {
    let (context, task) = initialize_accounts().await;
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    let wrong = format!("{}-wrong", testing::administrator_password());
    let first = host.sign_in("administrator", &wrong).await;
    for _ in 0..4 {
        host.number -= 1;
        assert_eq!(host.sign_in("administrator", &wrong).await, first);
    }
    let password = testing::administrator_password();
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    host.end().await;
}

#[task::test]
async fn the_first_account_signs_in_and_no_second_one_follows() {
    let (context, task) = initialize_without_account().await;
    let password = testing::administrator_password();
    let unreadable = [format!("{password}\t"), format!("~XC{password}")];
    let create = |user_name, password| Message::CreateFirstAccount {
        user_name,
        password: Password(password),
    };
    let mut host = Host::connect(context, task).await;
    let required = Response::Locked(SessionState::AccountRequired);
    assert_eq!(host.answer().await, std::slice::from_ref(&required));
    // The prompt cannot read a control character or the start of a frame.
    for refused in unreadable.iter().map(String::as_str).chain([""]) {
        let answer = host.request(create("alice", refused)).await;
        assert_eq!(code(&answer), FailureCode::InvalidRequest);
    }
    let answer = host.request(create("not a name", password)).await;
    assert_eq!(code(&answer), FailureCode::InvalidRequest);
    assert_eq!(host.request(HELLO).await, required);

    // Two hosts at the same time: one account, and one refusal.
    let mut other = Host::connect(context, task).await;
    assert_eq!(other.answer().await, [required]);
    let answers = embassy_futures::join::join(
        host.request(create("alice", password)),
        other.request(create("bob", password)),
    )
    .await;
    let disabled = Response::Locked(SessionState::Disabled);
    let (winner, name, mut loser, refusal) = if answers.0 == disabled {
        (host, "alice", other, answers.1)
    } else {
        assert_eq!(answers.1, disabled);
        (other, "bob", host, answers.0)
    };
    assert_eq!(code(&refusal), FailureCode::Failed);
    let users = context.users_manager;
    assert!(users.get_user_identifier(name).is_ok());
    assert!(users.get_user_identifier("alice").is_ok() != users.get_user_identifier("bob").is_ok());

    // The other host sees the account, and cannot create one.
    let locked = Response::Locked(SessionState::SignInRequired);
    assert_eq!(loser.request(HELLO).await, locked);
    let answer = loser.request(create("carol", password)).await;
    assert_eq!(code(&answer), FailureCode::Failed);
    loser.end().await;

    // The first account is a member of `sudo`.
    let mut winner = winner;
    assert_eq!(winner.request(Message::Enable).await, PRIVILEGED);
    winner.end().await;
}

/// Only root can start this session, because the sign-in reads the accounts.
#[task::test]
async fn an_ordinary_user_cannot_start_a_session_with_a_sign_in() {
    let (context, task) = initialize_accounts().await;
    let guest = context.users_manager.get_user_identifier("guest").unwrap();
    let arguments = ["sign-in", "~XCCQEFBQAAAAA="];
    let (status, output) = transfer_as(context, task, guest, &arguments, b"").await;
    assert_ne!(status, 0);
    assert!(responses(&output).is_empty());
    let (status, _) = transfer(context, task, &["sign-in"], b"").await;
    assert_ne!(status, 0);
}

#[task::test]
async fn control_c_and_a_closed_console_end_the_locked_state() {
    let (context, task) = initialize_accounts().await;
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    host.write([INTERRUPT]);
    assert!(host.silence().await < Duration::from_secs(5));
    // The input file has no more bytes after the first request.
    let mut line = [0; MAXIMUM_LINE];
    let length = encode_frame(1, &HELLO, &mut line).unwrap();
    let hello = std::str::from_utf8(&line[..length - 1]).unwrap();
    let (status, output) = transfer(context, task, &["sign-in", hello], b"").await;
    assert_eq!(status, 0);
    assert_eq!(
        responses(&output),
        [Response::Locked(SessionState::SignInRequired)]
    );
}

/// The shutdown of the board must not wait for a host.
#[task::test]
async fn a_stop_request_ends_the_session_of_a_silent_host() {
    let (context, task) = initialize_accounts().await;
    for signed_in in [false, true] {
        let mut host = Host::connect(context, task).await;
        host.answer().await;
        if signed_in {
            let password = testing::administrator_password();
            assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
        }
        let children = context.task_manager.get_children(task).unwrap();
        for child in children {
            let signal = task::signal::Signal::Termination;
            context.task_manager.send_signal(child, signal).unwrap();
        }
        assert!(host.silence().await < Duration::from_secs(5));
    }
}

/// The time limit of this session is 60 seconds. The end removes the temporary
/// file of an upload.
#[task::test]
async fn a_stop_request_ends_the_session_of_transfer_serve() {
    let (context, task) = initialize_accounts().await;
    let (arguments, number) = (vec!["serve".into()], NO_REQUEST);
    let mut host = Host::start(context, task, arguments, number).await;
    assert_eq!(host.answer().await, [PRIVILEGED]);
    host.request(Message::WriteBegin {
        path: "/transfer-test/upload",
        size: 2,
        mode: None,
    })
    .await;
    let temporary = async || {
        let path = "/transfer-test/upload.transfer";
        let file_system = context.virtual_file_system;
        file_system
            .get_statistics_for_task(task, &path)
            .await
            .is_ok()
    };
    assert!(temporary().await);
    let children = context.task_manager.get_children(task).unwrap();
    let session = *children.last().unwrap();
    let signal = task::signal::Signal::Termination;
    context.task_manager.send_signal(session, signal).unwrap();
    assert!(host.silence().await < Duration::from_secs(5));
    assert!(!temporary().await);
}

/// A session can remove the temporary file of a transfer in another session.
/// This transfer then fails, and the file that it replaces does not change. A new
/// transfer to the same path succeeds.
#[task::test]
async fn a_transfer_fails_when_another_session_removes_its_temporary_file() {
    let (context, task) = initialize_accounts().await;
    let serve = || Host::start(context, task, vec!["serve".into()], NO_REQUEST);
    let (mut first, mut second) = (serve().await, serve().await);
    assert_eq!(first.answer().await, [PRIVILEGED]);
    assert_eq!(second.answer().await, [PRIVILEGED]);
    let (path, temporary) = ("/transfer-test/upload", "/transfer-test/upload.transfer");
    let begin = Message::WriteBegin {
        path,
        size: 3,
        mode: None,
    };
    let end = |content: &[u8]| Message::WriteEnd {
        algorithm: HashAlgorithm::Sha256,
        digest: Sha256::digest(content).into(),
    };
    for (content, removed) in [(b"old", false), (b"new", true)] {
        assert_eq!(first.request(begin).await, Response::Done);
        let data = Message::WriteData { data: content };
        assert_eq!(first.request(data).await, Response::Done);
        if removed {
            let remove = Message::Remove { path: temporary };
            assert_eq!(second.request(remove).await, Response::Done);
        }
        let answer = first.request(end(content)).await;
        if removed {
            assert!(matches!(
                answer,
                Response::Failure(FailureCode::NotFound, _)
            ));
        } else {
            assert_eq!(answer, Response::Done);
        }
    }
    let mut answers = Vec::new();
    second.number += 1;
    second.write(numbered_frames(&[(second.number, Message::Read { path })]));
    while !matches!(answers.last(), Some(Response::DataEnd(_))) {
        answers.extend(second.answer().await);
    }
    assert_eq!(answers[0], Response::Data(b"old".to_vec()));

    // The first session continues, and the second one replaces its transfer.
    let remove = Message::Remove { path: temporary };
    for request in [begin, Message::WriteData { data: b"new" }] {
        assert_eq!(first.request(request).await, Response::Done);
    }
    for request in [remove, begin, Message::WriteData { data: b"two" }] {
        assert_eq!(second.request(request).await, Response::Done);
    }
    // Neither the end nor another request of the first session changes the second one.
    assert!(matches!(
        first.request(end(b"new")).await,
        Response::Failure(FailureCode::NotFound, _)
    ));
    assert_eq!(second.request(end(b"two")).await, Response::Done);
    assert_eq!(second.request(begin).await, Response::Done);
    assert_eq!(first.request(remove).await, Response::Done);
    assert_eq!(first.request(begin).await, Response::Done);
    assert_eq!(second.request(Message::Describe).await, Response::Done);
    assert_eq!(
        first.request(Message::WriteData { data: b"end" }).await,
        Response::Done
    );
    assert_eq!(first.request(end(b"end")).await, Response::Done);
}

/// After an error of the storage, the open file gives no statistics.
#[task::test]
async fn a_failed_write_keeps_the_temporary_file_of_another_session() {
    let (context, task) = initialize_accounts().await;
    let volume = "/transfer-test/small";
    let _ = context
        .virtual_file_system
        .create_directory(task, &volume)
        .await;
    mount_small(context, task, volume).await;
    let serve = || Host::start(context, task, vec!["serve".into()], NO_REQUEST);
    let (mut first, mut second) = (serve().await, serve().await);
    assert_eq!(first.answer().await, [PRIVILEGED]);
    assert_eq!(second.answer().await, [PRIVILEGED]);
    let begin = |size| Message::WriteBegin {
        path: "/transfer-test/small/upload",
        size,
        mode: None,
    };
    let remove = Message::Remove {
        path: "/transfer-test/small/upload.transfer",
    };
    assert_eq!(first.request(begin(1024 * 64)).await, Response::Done);
    for request in [remove, begin(3), Message::WriteData { data: b"two" }] {
        assert_eq!(second.request(request).await, Response::Done);
    }
    let data = [7; MAXIMUM_DATA];
    let mut answer = Response::Done;
    while answer == Response::Done {
        answer = first.request(Message::WriteData { data: &data }).await;
    }
    assert!(matches!(answer, Response::Failure(FailureCode::NoSpace, _)));
    let end = Message::WriteEnd {
        algorithm: HashAlgorithm::Sha256,
        digest: Sha256::digest(b"two").into(),
    };
    assert_eq!(second.request(end).await, Response::Done);
}

/// The locked state stays open longer than a signed-in session. In this one, an
/// upload can wait 7 seconds, and 10 seconds without a request end the session.
#[task::test]
async fn a_silent_session_ends_10_seconds_after_the_last_request() {
    let (context, task) = initialize_accounts().await;
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    task::sleep(Duration::from_secs(11)).await;
    let password = testing::administrator_password();
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    let path = "/transfer-test/slow";
    let begin = Message::WriteBegin {
        path,
        size: 2,
        mode: None,
    };
    assert_eq!(host.request(begin).await, Response::Done);
    for pause in [7, 4] {
        task::sleep(Duration::from_secs(pause)).await;
        // `Hello` starts the time again, and the upload stays open.
        assert_eq!(host.request(HELLO).await, PRIVILEGED);
        let data = Message::WriteData { data: b"x" };
        assert_eq!(host.request(data).await, Response::Done);
    }
    let end = Message::WriteEnd {
        algorithm: HashAlgorithm::Sha256,
        digest: Sha256::digest(b"xx").into(),
    };
    assert_eq!(host.request(end).await, Response::Done);
    // A line that is not a request does not start the time again.
    host.write(*b"~XCAAAA\n");
    let time = host.silence().await;
    assert!(
        (Duration::from_secs(9)..Duration::from_secs(13)).contains(&time),
        "{time:?}"
    );
}

/// The rest of a frame would be a user name with echo at the next prompt.
#[task::test]
async fn a_session_reads_the_end_of_a_line_before_it_ends() {
    let (context, task) = initialize_accounts().await;
    let password = testing::administrator_password();
    // The retry limit permits one check of an account at a time, so the hosts sign
    // in one after the other. The sessions then end at the same time.
    let mut hosts = Vec::new();
    for part in ["~X", "~XC", "~XCAAAA"] {
        let mut host = Host::connect(context, task).await;
        host.answer().await;
        assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
        hosts.push((host, part, Instant::now()));
    }
    let session = async |(host, part, start): (Host, &str, Instant)| {
        let console = host.console;
        task::sleep(Duration::from_millis(9_500).saturating_sub(start.elapsed())).await;
        // The checksum is wrong, so this is not a request.
        host.write(part.bytes());
        let rest = async {
            task::sleep(Duration::from_secs(1)).await;
            console.0.lock().unwrap().input.extend(*b"AAAA\n");
        };
        let (time, ()) = embassy_futures::join::join(host.silence(), rest).await;
        assert!(time < Duration::from_secs(3), "{part}: {time:?}");
        assert!(console.0.lock().unwrap().input.is_empty(), "{part}");
    };
    let hosts: [_; 3] = hosts.try_into().ok().unwrap();
    embassy_futures::join::join_array(hosts.map(session)).await;
}

/// Writes the variables that `sudo` also sets.
struct ShowVariables;

impl ExecutableTrait for ShowVariables {
    fn main(mut standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let tasks = standard.context.task_manager;
            let task = tasks.get_current_task_identifier().await;
            for name in ["User", "HOME"] {
                let variable = tasks.get_environment_variable(task, name).unwrap();
                let line = format!("{name}={}", variable.get_value());
                standard.out().write_line(line.as_bytes()).await.unwrap();
            }
            Ok(())
        })
    }
}

/// As with `sudo`, a program of the session does not use the home of another user.
#[task::test]
async fn a_program_has_the_variables_of_root() {
    let (context, task) = initialize_accounts().await;
    mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[(&"/applications/executables/show-variables", ShowVariables)]
    )
    .await
    .unwrap();
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    let password = testing::administrator_password();
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    let run = Message::Run {
        path: "show-variables",
        arguments: "",
    };
    let output = host.run(run).await;
    let root = context.users_manager.get_user_home(UserIdentifier::ROOT);
    let expected = format!("User=root\nHOME={}\n", root.unwrap());
    assert_eq!(output, (expected, 0));
    host.end().await;
}

const LINE: [u8; 100] = [b'x'; 100];

/// Leaves a task that has the output open, and ends.
struct Writer;

impl ExecutableTrait for Writer {
    fn main(mut standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            // A read of the console would wait for the host.
            assert_eq!(standard.input().read(&mut [0; 8]).await, Ok(0));
            let attributes = standard.out().control(GET_TERMINAL_ATTRIBUTES, &()).await;
            assert!(attributes.is_err());
            // More than the pipe can hold.
            for _ in 0..13 {
                assert_eq!(standard.out().write(&LINE).await, Ok(LINE.len()));
            }
            assert_eq!(standard.error().write(b"end").await, Ok(3));
            let tasks = standard.context.task_manager;
            let task = tasks.get_current_task_identifier().await;
            tasks
                .spawn(task, "Background", None, async move |_| {
                    task::sleep(Duration::from_secs(60)).await;
                    drop(standard);
                })
                .await
                .unwrap();
            Err(core::num::NonZeroUsize::new(3).unwrap())
        })
    }
}

/// Closes its streams a long time before its end.
struct Closer;

impl ExecutableTrait for Closer {
    fn main(standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        drop(standard);
        Box::pin(async {
            task::sleep(Duration::from_millis(50)).await;
            Ok(())
        })
    }
}

/// Writes until an error, and keeps it.
struct Endless;

static WRITE_ERROR: Mutex<Option<io_error::Kind>> = Mutex::new(None);

impl ExecutableTrait for Endless {
    fn main(mut standard: Standard<'static>, _: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let error = loop {
                if let Err(error) = standard.out().write(&LINE).await {
                    break error;
                }
            };
            *WRITE_ERROR.lock().unwrap() = Some(error);
            Ok(())
        })
    }
}

/// The session does not wait for a program that nobody can stop any more.
#[task::test]
async fn a_console_error_ends_the_session_and_the_output_of_the_program() {
    let (context, task) = initialize_accounts().await;
    mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[(&"/applications/executables/endless", Endless)]
    )
    .await
    .unwrap();
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    let password = testing::administrator_password();
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    let run = Message::Run {
        path: "endless",
        arguments: "",
    };
    host.write(numbered_frames(&[(host.number + 1, run)]));
    while host.console.0.lock().unwrap().output.len() < 10_000 {
        task::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(*WRITE_ERROR.lock().unwrap(), None);
    host.console.0.lock().unwrap().is_broken = true;
    assert_ne!(host.handle.join().await, 0);
    let start = Instant::now();
    while WRITE_ERROR.lock().unwrap().is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the program continues"
        );
        task::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(
        *WRITE_ERROR.lock().unwrap(),
        Some(io_error::Kind::BrokenPipe)
    );
}

/// The host must separate the output from the log, and a program must not read the
/// next request by accident.
#[task::test]
async fn a_program_has_a_pipe_and_not_the_console() {
    let (context, task) = initialize_accounts().await;
    mount_executables!(
        context,
        context.virtual_file_system,
        task,
        &[
            (&"/applications/executables/writer", Writer),
            (&"/applications/executables/closer", Closer)
        ]
    )
    .await
    .unwrap();
    let mut host = Host::connect(context, task).await;
    host.answer().await;
    let password = testing::administrator_password();
    assert_eq!(host.sign_in("administrator", password).await, PRIVILEGED);
    let run = |path| Message::Run {
        path,
        arguments: "",
    };
    let expected = String::from_utf8(LINE.repeat(13)).unwrap() + "end";
    assert_eq!(host.run(run("writer")).await, (expected, -3));
    assert_eq!(host.run(run("closer")).await, (String::new(), 0));
    host.end().await;
}

/// Keeps the lines of the system log. Each test has its own process.
struct Log(Mutex<Vec<(log::Level, String)>>);

static LOG: Log = Log(Mutex::new(Vec::new()));

impl log::LoggerTrait for Log {
    fn enabled(&self, _: log::Level) -> bool {
        true
    }

    fn write(&self, _: std::fmt::Arguments) {}

    fn log(&self, record: &log::Record) {
        let line = record.arguments.to_string();
        self.0.lock().unwrap().push((record.level, line));
    }
}

/// Run `session` and return the lines that it writes to the log.
async fn logged(session: impl Future<Output = ()>) -> Vec<(log::Level, String)> {
    LOG.0.lock().unwrap().clear();
    session.await;
    let mut lines = core::mem::take(&mut *LOG.0.lock().unwrap());
    lines.retain(|(_, line)| line.starts_with("transfer:"));
    lines
}

/// The console of the host can show the log. A line has no reason, and no text that
/// the host sent.
#[task::test]
async fn each_sign_in_has_one_line_in_the_log() {
    // The first logger stays, so this comes before the one of the harness.
    log::initialize(&LOG).unwrap();
    let (context, task) = initialize_accounts().await;
    let password = testing::administrator_password();
    let wrong = format!("{password}-wrong");
    let lines = logged(async {
        for user_name in ["administrator", "guest"] {
            let mut host = Host::connect(context, task).await;
            host.answer().await;
            for refused in [user_name, "absent"] {
                host.sign_in(refused, &wrong).await;
            }
            host.sign_in(user_name, password).await;
            host.end().await;
        }
    })
    .await;
    // A member of `sudo` has a session of root, and the line has their own account.
    let line = |user_name, state| {
        let user = context.users_manager.get_user_identifier(user_name);
        let user = user.unwrap().as_u16();
        let line = format!("transfer: user {user} signed in: {state}");
        (log::Level::Information, line)
    };
    let refused = (log::Level::Warning, "transfer: sign-in refused".to_string());
    assert_eq!(
        lines,
        [
            refused.clone(),
            refused.clone(),
            line("administrator", "Privileged"),
            refused.clone(),
            refused,
            line("guest", "Unprivileged"),
        ]
    );
}

/// The refusal of a first account is fast, so it must not remove older lines.
#[task::test]
async fn only_a_created_first_account_has_a_line_in_the_log() {
    log::initialize(&LOG).unwrap();
    let (context, task) = initialize_without_account().await;
    let password = Password(testing::administrator_password());
    let lines = logged(async {
        let mut host = Host::connect(context, task).await;
        let mut other = Host::connect(context, task).await;
        host.answer().await;
        other.answer().await;
        for user_name in ["not a name", "alice"] {
            host.request(Message::CreateFirstAccount {
                user_name,
                password,
            })
            .await;
        }
        for _ in 0..3 {
            let answer = other
                .request(Message::CreateFirstAccount {
                    user_name: "bob",
                    password,
                })
                .await;
            assert_eq!(code(&answer), FailureCode::Failed);
        }
        host.end().await;
        other.end().await;
    })
    .await;
    let user = context.users_manager.get_user_identifier("alice").unwrap();
    let line = format!(
        "transfer: user {} created the first account: Disabled",
        user.as_u16()
    );
    assert_eq!(lines, [(log::Level::Information, line)]);
}
