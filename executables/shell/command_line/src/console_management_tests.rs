use super::*;
use console_protocol::{
    Event, FailureCode, LineDecoder, MAXIMUM_LINE, Message, Password, SessionState, encode_frame,
};

const HELLO: Message<'static> = Message::Hello {
    minimum_version: console_protocol::VERSION,
    maximum_version: console_protocol::VERSION,
};

/// One frame without its line feed.
fn frame(number: u8, message: &Message<'_>) -> String {
    let mut line = [0; MAXIMUM_LINE];
    let length = encode_frame(number, message, &mut line).unwrap();
    String::from_utf8(line[..length - 1].to_vec()).unwrap()
}

fn sign_in(password: &str) -> Message<'_> {
    Message::Authenticate {
        user_name: "administrator",
        password: Password(password),
    }
}

/// Assert that the login gives the frame of `Hello` to its caller. `case` names the input in the
/// message of a failure, because the input can hold a password.
async fn assert_finds_hello(shell: &mut Shell, case: &str) {
    match shell.authenticate().await {
        Err(crate::Error::ConsoleManagement(hello)) => assert_eq!(hello, frame(1, &HELLO)),
        other => panic!("case: {case:?}, result: {other:?}"),
    }
}

/// A host sends `Hello` again until it gets an answer. The shell must not take
/// the frame as the password of the new account.
#[task::test]
async fn login_does_not_take_a_repeated_hello_as_a_new_password() {
    let hello = frame(1, &HELLO);
    let input = format!("alice\n{hello}\n{hello}\n");
    let (mut shell, _) = shell_without_account(input.as_bytes()).await;
    assert_finds_hello(&mut shell, "first frame").await;
    // The second frame is at the prompt for the user name.
    assert_finds_hello(&mut shell, "second frame").await;
    let users = shell.context.users_manager;
    assert!(users.get_user_identifier("alice").is_err());
}

#[task::test]
async fn login_finds_hello_at_each_prompt() {
    let hello = frame(1, &HELLO);
    let password = testing::administrator_password();
    let interactive = xila::file_system::character_device::TerminalAttributes::INTERACTIVE;
    for before in ["", "\n", "alice\n", "alice\npass", "al\u{e9}ce"] {
        let input = format!("{before}{hello}\n");
        let (mut shell, state) =
            shell_with_login_terminal("/devices/hello", input.as_bytes()).await;
        assert_finds_hello(&mut shell, before).await;
        assert_eq!(state.attributes(), interactive);
    }
    let input = format!("alice\n{password}\n{hello}\n");
    let (mut shell, _) = shell_without_account(input.as_bytes()).await;
    assert_finds_hello(&mut shell, "second prompt for a new password").await;
    // The first password of an account that has none.
    for before in ["", "password\n"] {
        let input = format!("administrator\n\n{before}{hello}\n");
        let (mut shell, state) =
            shell_with_login_terminal("/devices/hello", input.as_bytes()).await;
        remove_administrator_password(&shell).await;
        assert_finds_hello(&mut shell, before).await;
        assert_eq!(state.attributes(), interactive);
    }
}

/// Another frame, a damaged one or an incomplete one is not a name or a password.
#[task::test]
async fn login_discards_each_other_frame() {
    let password = testing::administrator_password();
    let long = "x".repeat(256);
    let without_number = frame(0, &HELLO);
    let hello = frame(1, &HELLO);
    let damaged = hello.replace("AQ", "AR");
    assert_ne!(damaged, hello);
    let frames = [
        frame(1, &sign_in(password)),
        frame(1, &sign_in(&long)),
        frame(1, &Message::Describe),
        without_number,
        damaged,
        format!("{hello}x"),
        "~XC".into(),
        "~XC\u{e9}".into(),
    ];
    let mut input = Vec::new();
    for line in [String::from("administrator"), password.into()] {
        for frame in &frames {
            input.extend_from_slice(frame.as_bytes());
            input.push(b'\n');
        }
        // Not a character.
        input.extend(b"~XC\xff\n");
        input.extend_from_slice(line.as_bytes());
        input.push(b'\n');
    }
    let (mut shell, _) = shell_with_login_terminal("/devices/other_frames", &input).await;
    assert_eq!(
        shell.authenticate().await.unwrap().as_deref(),
        Some("administrator")
    );
    assert_eq!(errors_written(&mut shell).await, "");
}

/// A person typed a part of a name, or the console has other text, before the
/// frame of a host. The frame is not a name, and its password does not stay in
/// memory: the shell overwrites the line, and the buffer never grows.
#[task::test]
async fn a_frame_after_a_part_of_a_name_is_discarded_and_overwritten() {
    let password = testing::administrator_password();
    let request = frame(1, &sign_in(password));
    let input = format!("ali{request}\n~X~XC~XC{request}\nadministrator\n{password}\n");
    let (mut shell, _) =
        shell_with_login_terminal("/devices/frame_after_text", input.as_bytes()).await;
    let wiped = &crate::sudo::tests::WIPED_BUFFERS;
    wiped.set(0);
    let user_name = shell.authenticate().await.unwrap().unwrap();
    assert_eq!(user_name, "administrator");
    assert_eq!(user_name.capacity(), 32);
    // Two frames, then the lines of the name and of the password at their end.
    assert_eq!(wiped.get(), 4);
}

/// No account has a name that is longer than its buffer.
#[task::test]
async fn a_name_that_does_not_fit_in_its_buffer_is_refused() {
    for (length, fits) in [(32, true), (33, false)] {
        let input = format!("{}\n\n", "a".repeat(length));
        let (mut shell, _) =
            shell_with_login_terminal("/devices/long_name", input.as_bytes()).await;
        let result = shell.authenticate().await;
        assert_eq!(matches!(result, Err(crate::Error::LineTooLong)), !fits);
    }
}

/// The launch gives the root identity, so only root can ask for it.
#[task::test]
async fn only_a_root_shell_starts_the_responder() {
    let mut shell = shell().await;
    let users = shell.context.users_manager;
    let user = users.get_user_identifier("administrator").unwrap();
    let tasks = shell.context.task_manager;
    tasks.set_user(shell.task, user).unwrap();
    let result = shell.manage_console(frame(1, &HELLO)).await;
    tasks
        .set_user(shell.task, xila::users::UserIdentifier::ROOT)
        .unwrap();
    assert!(matches!(result, Err(crate::Error::PermissionDenied)));
}

/// A host signs in with frames, and ends its session. Then a person logs in at
/// the prompt, which the shell shows again.
#[task::test]
async fn a_host_signs_in_and_the_prompt_comes_back() {
    shell_authentication::reset_for_tests();
    let password = testing::administrator_password();
    let wrong = format!("{password}-wrong");
    let mut input = String::new();
    for (number, message) in (1..).zip([
        HELLO,
        Message::Statistics { path: "/" },
        sign_in(&wrong),
        sign_in(password),
        Message::End,
    ]) {
        input.push_str(&frame(number, &message));
        input.push('\n');
    }
    input.push_str(&format!("administrator\n{password}\nexit\n"));
    let (mut shell, state) =
        shell_with_login_terminal("/devices/management", input.as_bytes()).await;
    mount_executables!(
        shell.context,
        shell.context.virtual_file_system,
        shell.task,
        &[(
            &"/applications/executables/transfer",
            transfer_application::TransferExecutable
        )]
    )
    .await
    .unwrap();
    assert_eq!(shell.main(Vec::new()).await, Ok(()));
    assert_eq!(state.unread(), b"");
    assert_eq!(shell.user, "administrator");

    let output = contents(&shell, "/shell-output").await;
    let mut decoder = LineDecoder::new();
    let mut answers = Vec::new();
    for byte in output.bytes() {
        if let Some(Event::Line {
            frame: Some(Ok(frame)),
            ..
        }) = decoder.push(byte)
        {
            answers.push((
                frame.number,
                match frame.message.unwrap() {
                    Message::Welcome { state, .. } => Ok(Some(state)),
                    Message::Done => Ok(None),
                    Message::Failure { code, .. } => Err(code),
                    other => panic!("{other:?}"),
                },
            ));
        }
    }
    // A new image has no marker file.
    assert_eq!(
        answers,
        [
            (1, Ok(Some(SessionState::SignInRequired))),
            (2, Err(FailureCode::PermissionDenied)),
            (3, Err(FailureCode::AuthenticationFailed)),
            (4, Ok(Some(SessionState::Disabled))),
            (5, Ok(None)),
        ]
    );
    assert!(!output.contains(password));
}

/// Without the executable, the login continues.
#[task::test]
async fn login_continues_when_the_board_has_no_responder() {
    let mut input = format!("{}\n", frame(1, &HELLO)).into_bytes();
    input.extend(login_input());
    input.extend(b"exit\n");
    let (mut shell, _) = shell_with_login_terminal("/devices/no_responder", &input).await;
    assert_eq!(shell.main(Vec::new()).await, Ok(()));
    assert_eq!(shell.user, "administrator");
    assert_ne!(errors_written(&mut shell).await, "");
}

/// Asks its shell to stop, as the shutdown does.
struct StopShell;

impl xila::executable::ExecutableTrait for StopShell {
    fn main(
        standard: xila::executable::Standard<'static>,
        _: Vec<String>,
    ) -> xila::executable::MainFuture {
        Box::pin(async move {
            let tasks = standard.context.task_manager;
            let task = tasks.get_current_task_identifier().await;
            let shell = tasks.get_parent(task).unwrap();
            tasks
                .send_signal(shell, task::signal::Signal::Termination)
                .unwrap();
            Ok(())
        })
    }
}

/// The shutdown must not wait for a host, and must not see a new prompt.
#[task::test]
async fn a_stop_request_ends_the_login_of_a_host() {
    for before_the_session in [true, false] {
        let mut input = format!("{}\n", frame(1, &HELLO)).into_bytes();
        input.extend(login_input());
        let (mut shell, state) = shell_with_login_terminal("/devices/stop", &input).await;
        let (tasks, task) = (shell.context.task_manager, shell.task);
        if before_the_session {
            // There is no responder, so its start would give an error.
            tasks
                .send_signal(task, task::signal::Signal::Termination)
                .unwrap();
        } else {
            mount_executables!(
                shell.context,
                shell.context.virtual_file_system,
                task,
                &[(&"/applications/executables/transfer", StopShell)]
            )
            .await
            .unwrap();
        }
        let status = shell.main(Vec::new()).await;
        while tasks.pop_signal(task).unwrap().is_some() {}
        assert_eq!(status, Err(crate::commands::STOPPED_STATUS));
        assert_eq!(state.unread(), login_input());
        assert_eq!(errors_written(&mut shell).await, "");
    }
}
