//! Console debugging: each missing gate or failed identity check prevents
//! access, and an allowed session captures the screen and injects input.

use console_protocol::debugging::{InputState, PixelFormat, Selector};
use graphics::{headless_screen::HeadlessScreenDevice, lvgl, screenshot::ScreenCaptureFormat};
use transfer_application::{DEBUGGING_MARKER_PATH, MARKER_PATH};
use users::names::SUDO_GROUP_IDENTIFIER;

use super::*;

const WIDTH: u16 = 320;
const HEIGHT: u16 = 480;

const GUEST: UserIdentifier = UserIdentifier::new(263);
const ADMINISTRATOR: UserIdentifier = UserIdentifier::new(264);

async fn add_user(
    context: &'static ExecutableContext,
    user: UserIdentifier,
    group: u16,
    name: &str,
) {
    let group = GroupIdentifier::new(group);
    context
        .users_manager
        .add_group(group, name, &[user])
        .unwrap();
    context
        .users_manager
        .add_user(user, name, group, "/")
        .unwrap();
}

/// A screenshot, a pointer click and text input.
fn requests() -> Vec<u8> {
    frames(&[
        Message::DebugRequest(Request::Screenshot),
        Message::DebugRequest(Request::PointerClick { x: 1, y: 1 }),
        Message::DebugRequest(Request::Text { text: "a" }),
        Message::End,
    ])
}

/// Serve [`requests`] and check that the session refuses each of them.
async fn assert_denied(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    identity: Option<UserIdentifier>,
) {
    let (status, output) =
        transfer_with(context, task, user, identity, &["serve"], &requests()).await;
    assert_eq!(status, 0);
    let answers = responses(&output);
    assert!(matches!(
        answers.as_slice(),
        [
            Response::Welcome {
                debugging: false,
                ..
            },
            Response::Failure(FailureCode::PermissionDenied, _),
            Response::Failure(FailureCode::PermissionDenied, _),
            Response::Failure(FailureCode::PermissionDenied, _),
            Response::Done,
        ]
    ));
}

/// The greeting of a session advertises debugging.
async fn is_advertised(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
) -> bool {
    let input = frames(&[Message::End]);
    let (status, output) = transfer_as(context, task, user, &["serve"], &input).await;
    assert_eq!(status, 0);
    matches!(
        responses(&output).first(),
        Some(Response::Welcome {
            debugging: true,
            ..
        })
    )
}

#[task::test]
async fn each_missing_gate_and_identity_check_prevents_debugging() {
    let (context, task) = initialize().await;
    let file_system = context.virtual_file_system;
    add_user(context, GUEST, 263, "debug_guest").await;
    add_user(context, ADMINISTRATOR, 264, "debug_administrator").await;
    context
        .users_manager
        .add_to_group(ADMINISTRATOR, SUDO_GROUP_IDENTIFIER)
        .unwrap();
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);

    // The transfer marker alone does not enable debugging.
    assert_denied(context, task, UserIdentifier::ROOT, None).await;

    // Only root can create the debugging marker.
    for user in [GUEST, ADMINISTRATOR] {
        let (status, _) = transfer_as(context, task, user, &["enable", "debugging"], b"").await;
        assert_ne!(status, 0);
    }
    assert_denied(context, task, UserIdentifier::ROOT, None).await;

    let enable = ["enable", "debugging"];
    assert_eq!(transfer(context, task, &enable, b"").await.0, 0);
    assert!(is_advertised(context, task, UserIdentifier::ROOT).await);
    assert!(is_advertised(context, task, ADMINISTRATOR).await);

    // The session user and the parent user both need root or `sudo`.
    assert_denied(context, task, GUEST, None).await;
    assert_denied(context, task, UserIdentifier::ROOT, Some(GUEST)).await;
    assert_denied(context, task, GUEST, Some(UserIdentifier::ROOT)).await;
    assert_denied(context, task, ADMINISTRATOR, Some(GUEST)).await;
    assert_denied(context, task, GUEST, Some(ADMINISTRATOR)).await;

    // The marker must belong to root.
    file_system
        .set_ownership(task, DEBUGGING_MARKER_PATH, Some(GUEST), None)
        .await
        .unwrap();
    assert_denied(context, task, UserIdentifier::ROOT, None).await;
    file_system
        .set_ownership(
            task,
            DEBUGGING_MARKER_PATH,
            Some(UserIdentifier::ROOT),
            None,
        )
        .await
        .unwrap();

    // Neither the group nor other users can write the marker.
    for mode in [0o664, 0o646] {
        file_system
            .set_permissions(
                task,
                DEBUGGING_MARKER_PATH,
                Permissions::from_octal(mode).unwrap(),
            )
            .await
            .unwrap();
        assert_denied(context, task, UserIdentifier::ROOT, None).await;
    }

    // The marker must be a regular file, not a link to one.
    file_system
        .remove(task, Path::from_str(DEBUGGING_MARKER_PATH))
        .await
        .unwrap();
    file_system
        .create_symlink(
            task,
            Path::from_str(MARKER_PATH),
            Path::from_str(DEBUGGING_MARKER_PATH),
        )
        .await
        .unwrap();
    assert_denied(context, task, UserIdentifier::ROOT, None).await;

    // The marker must not be a directory.
    file_system
        .remove(task, Path::from_str(DEBUGGING_MARKER_PATH))
        .await
        .unwrap();
    file_system
        .create_directory(task, &DEBUGGING_MARKER_PATH)
        .await
        .unwrap();
    assert_denied(context, task, UserIdentifier::ROOT, None).await;
    file_system
        .remove(task, Path::from_str(DEBUGGING_MARKER_PATH))
        .await
        .unwrap();
    assert_eq!(transfer(context, task, &enable, b"").await.0, 0);
    assert!(is_advertised(context, task, UserIdentifier::ROOT).await);

    // The debugging marker alone does not start a session.
    assert_eq!(transfer(context, task, &["disable"], b"").await.0, 0);
    let (status, output) = transfer(context, task, &["serve"], &requests()).await;
    assert_ne!(status, 0);
    assert!(responses(&output).is_empty());
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);

    // A parent directory that other users can write protects no marker.
    file_system
        .set_permissions(
            task,
            "/configuration/system",
            Permissions::from_octal(0o777).unwrap(),
        )
        .await
        .unwrap();
    let (_, output) = transfer(context, task, &["status", "debugging"], b"").await;
    assert_eq!(output, b"disabled\n");
    let (status, output) = transfer(context, task, &["serve"], &requests()).await;
    assert_ne!(status, 0);
    assert!(responses(&output).is_empty());
}

/// The console of a session whose host sends requests while it runs.
struct Line {
    input: Mutex<VecDeque<u8>>,
    output: Mutex<Vec<u8>>,
    /// The output blocks when it holds this number of bytes.
    limit: Mutex<usize>,
}

static LINE: Line = Line {
    input: Mutex::new(VecDeque::new()),
    output: Mutex::new(Vec::new()),
    limit: Mutex::new(usize::MAX),
};

struct LineDevice;

impl DirectBaseOperations for LineDevice {
    fn read(
        &self,
        _: &mut Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<io_error::Result<usize>> {
        let mut input = LINE.input.lock().unwrap();
        if input.is_empty() {
            return Poll::Ready(Err(io_error::Kind::WouldBlock));
        }
        let count = input.len().min(buffer.len());
        for (byte, value) in buffer.iter_mut().zip(input.drain(..count)) {
            *byte = value;
        }
        Poll::Ready(Ok(count))
    }

    fn write(
        &self,
        context: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<io_error::Result<usize>> {
        let mut output = LINE.output.lock().unwrap();
        let room = LINE.limit.lock().unwrap().saturating_sub(output.len());
        if room == 0 {
            context.waker().wake_by_ref();
            return Poll::Pending;
        }
        let count = room.min(buffer.len());
        output.extend_from_slice(&buffer[..count]);
        Poll::Ready(Ok(count))
    }
}

impl MountOperations for LineDevice {}
impl DirectCharacterDevice for LineDevice {}

fn send(message: Message<'_>) {
    static NUMBER: Mutex<u8> = Mutex::new(0);
    let mut number = NUMBER.lock().unwrap();
    *number += 1;
    let mut line = [0; MAXIMUM_LINE];
    let length = encode_frame(*number, &message, &mut line).unwrap();
    LINE.input.lock().unwrap().extend(&line[..length]);
}

async fn wait_until(mut condition: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if condition() {
            return;
        }
        task::sleep(core::time::Duration::from_millis(10)).await;
    }
    panic!("the session does not answer");
}

/// Wait for `count` responses and take them from the output.
async fn receive(count: usize) -> Vec<Response> {
    wait_until(|| responses(&LINE.output.lock().unwrap()).len() >= count).await;
    responses(&core::mem::take(&mut *LINE.output.lock().unwrap()))
}

/// A marker that changes while a session runs stops its next debugging
/// request, and a screenshot in progress.
async fn assert_revocation(context: &'static ExecutableContext, task: TaskIdentifier) {
    let file_system = context.virtual_file_system;
    let device = "/transfer-test/line";
    file_system
        .mount_character_device(task, device, LineDevice)
        .await
        .unwrap();
    let input = File::open(file_system, task, device, AccessFlags::Read.into())
        .await
        .unwrap();
    let output = File::open(file_system, task, device, AccessFlags::Write.into())
        .await
        .unwrap();
    let flags = Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None);
    let errors = File::open(file_system, task, "/line-errors", flags)
        .await
        .unwrap();
    let standard = Standard::new(context, input, output, errors);
    let session = execute(
        context,
        "/applications/executables/transfer",
        vec!["serve".into()],
        standard,
        None,
    )
    .await
    .unwrap();
    assert_welcome(&receive(1).await);

    let resolution = Message::DebugRequest(Request::Resolution);
    let refused = |answers: &[Response]| {
        matches!(
            answers,
            [Response::Failure(FailureCode::PermissionDenied, _)]
        )
    };
    let enable = ["enable", "debugging"];

    // The debugging marker is removed.
    send(resolution);
    assert_eq!(receive(2).await[1], Response::Done);
    file_system
        .remove(task, Path::from_str(DEBUGGING_MARKER_PATH))
        .await
        .unwrap();
    send(resolution);
    assert!(refused(&receive(1).await));
    assert_eq!(transfer(context, task, &enable, b"").await.0, 0);

    // The debugging marker changes its owner.
    send(resolution);
    assert_eq!(receive(2).await[1], Response::Done);
    file_system
        .set_ownership(task, DEBUGGING_MARKER_PATH, Some(GUEST), None)
        .await
        .unwrap();
    send(resolution);
    assert!(refused(&receive(1).await));
    file_system
        .set_ownership(
            task,
            DEBUGGING_MARKER_PATH,
            Some(UserIdentifier::ROOT),
            None,
        )
        .await
        .unwrap();

    // The transfer marker is removed.
    send(resolution);
    assert_eq!(receive(2).await[1], Response::Done);
    assert_eq!(transfer(context, task, &["disable"], b"").await.0, 0);
    send(resolution);
    assert!(refused(&receive(1).await));
    assert_eq!(transfer(context, task, &["enable"], b"").await.0, 0);

    // The marker is removed during the first bands of a screenshot.
    *LINE.limit.lock().unwrap() = 4096;
    send(Message::DebugRequest(Request::Screenshot));
    wait_until(|| LINE.output.lock().unwrap().len() == 4096).await;
    file_system
        .remove(task, Path::from_str(DEBUGGING_MARKER_PATH))
        .await
        .unwrap();
    *LINE.limit.lock().unwrap() = usize::MAX;
    // The header, eight bands of ten frames and the failure.
    let answers = receive(82).await;
    assert_eq!(answers.len(), 82);
    assert!(matches!(answers[0], Response::Screenshot(..)));
    assert!(
        answers[1..81]
            .iter()
            .all(|answer| matches!(answer, Response::DebugData(_)))
    );
    assert!(refused(&answers[81..]));

    send(Message::End);
    assert_eq!(receive(1).await, [Response::Done]);
    assert_eq!(session.join().await, 0);
}

/// Start graphics on a screen with the size and pixel count of the boards.
async fn start_graphics(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> &'static graphics::Manager {
    let resolution = device::screen::Point::new(WIDTH as i16, HEIGHT as i16);
    let screen = Box::leak(Box::new(HeadlessScreenDevice::new(resolution).unwrap()));
    let manager: &'static graphics::Manager = Box::leak(Box::new(
        graphics::initialize_with_input_devices(
            context.time_manager,
            screen,
            &[],
            graphics::get_minimal_buffer_size(&resolution),
            true,
        )
        .await,
    ));
    graphics::set_ffi_manager(manager);
    context
        .task_manager
        .spawn(task, "Graphics", None, |_| {
            manager.r#loop(task::Manager::sleep)
        })
        .await
        .unwrap();
    manager
}

/// Run `transfer serve` with its output in memory: a screenshot is larger than
/// the test file system.
async fn serve(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    messages: &[Message<'_>],
) -> Vec<Response> {
    let file_system = context.virtual_file_system;
    let flags = Flags::new(
        AccessFlags::READ_WRITE,
        Some(CreateFlags::CREATE_TRUNCATE),
        None,
    );
    let mut input = File::open(file_system, task, "/input", flags)
        .await
        .unwrap();
    input.write(&frames(messages)).await.unwrap();
    input.flush().await.unwrap();
    input.set_position(&Position::Start(0)).await.unwrap();
    let errors = File::open(file_system, task, "/errors", flags)
        .await
        .unwrap();
    static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    let device = "/transfer-test/console";
    let _ = file_system
        .mount_character_device(
            task,
            device,
            TerminalBytes {
                echo: Some(&OUTPUT),
                ..TerminalBytes::default()
            },
        )
        .await;
    let output = File::open(file_system, task, device, AccessFlags::Write.into())
        .await
        .unwrap();
    let standard = Standard::new(context, input, output, errors);
    context.task_manager.set_user(task, user).unwrap();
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
    context
        .task_manager
        .set_user(task, UserIdentifier::ROOT)
        .unwrap();
    assert_eq!(status, 0);
    responses(&core::mem::take(&mut *OUTPUT.lock().unwrap()))
}

fn assert_welcome(answers: &[Response]) {
    assert_eq!(
        answers.first(),
        Some(&Response::Welcome {
            privileged: true,
            debugging: true
        })
    );
}

async fn capture(manager: &'static graphics::Manager) -> Vec<u8> {
    let mut capture = manager
        .begin_screen_capture(ScreenCaptureFormat::Rgb565, 8)
        .await
        .unwrap();
    let mut pixels = Vec::new();
    while let Some(band) = capture.next_band().await.unwrap() {
        pixels.extend_from_slice(band);
    }
    pixels
}

/// The centre of a new checkbox at `y`.
unsafe fn add_checkbox(y: i32) -> (u16, u16) {
    unsafe {
        let checkbox = lvgl::lv_checkbox_create(lvgl::lv_screen_active());
        lvgl::lv_obj_set_pos(checkbox, 40, y);
        lvgl::lv_obj_update_layout(checkbox);
        let mut area = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_coords(checkbox, &mut area);
        ((area.x1 + 8) as u16, ((area.y1 + area.y2) / 2) as u16)
    }
}

#[task::test]
async fn an_allowed_session_captures_the_screen_and_injects_input() {
    let (context, task) = initialize().await;
    add_user(context, ADMINISTRATOR, 264, "debug_administrator").await;
    context
        .users_manager
        .add_to_group(ADMINISTRATOR, SUDO_GROUP_IDENTIFIER)
        .unwrap();
    for arguments in [&["enable"][..], &["enable", "debugging"]] {
        assert_eq!(transfer(context, task, arguments, b"").await.0, 0);
    }
    let manager = start_graphics(context, task).await;
    let (first, second) = manager
        .lock()
        .await
        .with_lvgl(|_| unsafe { (add_checkbox(100), add_checkbox(400)) })
        .unwrap();

    // The pixels arrive in row order, in chunks of one frame.
    let expected = capture(manager).await;
    let mut answers = serve(
        context,
        task,
        ADMINISTRATOR,
        &[Message::DebugRequest(Request::Screenshot), Message::End],
    )
    .await
    .into_iter();
    assert_welcome(answers.as_slice());
    answers.next();
    assert_eq!(
        answers.next(),
        Some(Response::Screenshot(WIDTH, HEIGHT, PixelFormat::Rgb565))
    );
    let mut pixels = Vec::new();
    for answer in answers.by_ref() {
        match answer {
            Response::DebugData(data) => {
                assert!(data.len() <= MAXIMUM_DATA);
                pixels.extend_from_slice(&data);
            }
            Response::Done => break,
            other => panic!("unexpected response in a screenshot: {other:?}"),
        }
    }
    assert_eq!(pixels.len(), usize::from(WIDTH) * usize::from(HEIGHT) * 2);
    assert_eq!(pixels, expected);
    assert_eq!(answers.collect::<Vec<_>>(), [Response::Done]);

    let text_area = manager
        .lock()
        .await
        .with_lvgl(|_| unsafe {
            let text_area = lvgl::lv_textarea_create(lvgl::lv_screen_active());
            lvgl::lv_obj_set_pos(text_area, 40, 180);
            lvgl::lv_group_focus_obj(text_area);
            text_area
        })
        .unwrap();
    assert!(!text_area.is_null());
    let pointer = |(x, y)| Message::DebugRequest(Request::PointerMove { x, y });
    let button = |state| Message::DebugRequest(Request::PointerButton { state });
    let answers = serve(
        context,
        task,
        ADMINISTRATOR,
        &[
            Message::DebugRequest(Request::Resolution),
            Message::DebugRequest(Request::Text { text: "hi" }),
            Message::DebugRequest(Request::PressKey { key: "backspace" }),
            Message::DebugRequest(Request::Key {
                key: "x",
                state: InputState::Pressed,
            }),
            Message::DebugRequest(Request::Key {
                key: "x",
                state: InputState::Released,
            }),
            Message::DebugRequest(Request::PointerClick {
                x: first.0,
                y: first.1,
            }),
            pointer(second),
            button(InputState::Pressed),
            button(InputState::Released),
            Message::End,
        ],
    )
    .await;
    assert_welcome(&answers);
    let done = Response::Done;
    let data = |text: &str| Response::DebugData(text.as_bytes().to_vec());
    let mut expected = vec![
        data("{\"width\":320,\"height\":480}"),
        done.clone(),
        data("{\"queued_bytes\":2}"),
    ];
    expected.resize(expected.len() + 9, done);
    assert_eq!(answers[1..], expected);

    let mut state = (None, Vec::new());
    for _ in 0..100 {
        task::sleep(core::time::Duration::from_millis(20)).await;
        let tree = manager.inspect_ui_tree(16, 4).await.unwrap();
        state = (
            tree.elements
                .iter()
                .find(|element| element.role == "lv_textarea")
                .and_then(|element| element.text.clone()),
            tree.elements
                .iter()
                .filter_map(|element| element.checked)
                .collect(),
        );
        if state == (Some("hx".into()), vec![true, true]) {
            break;
        }
    }
    assert_eq!(state, (Some("hx".into()), vec![true, true]));

    // Invalid and unsupported requests fail without ending the session. A
    // removed marker stops the requests that follow.
    let selector = Selector {
        role: "checkbox",
        name: "",
        text: "",
        button: "",
    };
    let answers = serve(
        context,
        task,
        UserIdentifier::ROOT,
        &[
            Message::DebugRequest(Request::PointerMove { x: WIDTH, y: 0 }),
            Message::DebugRequest(Request::PointerClick { x: u16::MAX, y: 0 }),
            Message::DebugRequest(Request::PressKey { key: "unknown" }),
            Message::DebugRequest(Request::Text { text: "\n" }),
            Message::DebugRequest(Request::Click(selector)),
            Message::DebugRequest(Request::Diagnostics),
            Message::DebugRequest(Request::Capabilities),
            Message::DebugRequest(Request::UserInterfaceTree {
                maximum_elements: 1,
                maximum_depth: 1,
            }),
            Message::Remove {
                path: DEBUGGING_MARKER_PATH,
            },
            Message::DebugRequest(Request::Screenshot),
            Message::End,
        ],
    )
    .await;
    assert_welcome(&answers);
    let codes: Vec<_> = answers[1..]
        .iter()
        .map(|answer| match answer {
            Response::Failure(code, _) => Some(*code),
            Response::Done => None,
            other => panic!("unexpected response: {other:?}"),
        })
        .collect();
    let mut expected = vec![Some(FailureCode::InvalidRequest); 8];
    expected.extend([None, Some(FailureCode::PermissionDenied), None]);
    assert_eq!(codes, expected);

    assert_eq!(
        transfer(context, task, &["enable", "debugging"], b"")
            .await
            .0,
        0
    );
    assert_revocation(context, task).await;
}
