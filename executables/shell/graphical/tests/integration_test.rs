#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

testing_support::instantiate_global_allocator!();

mod support;

use core::{ptr::null_mut, time::Duration};
use device::screen::Point;
use graphical_shell::ShellExecutable;
use support::{observe_unchanged, wait_for, wait_for_graphics};
use xila::{
    executable::{self, ExecutableTrait, Standard, mount_executables},
    graphics::{
        self, EventKind,
        input::{Key, State},
        lvgl,
    },
    task,
    virtual_file_system::File,
};

type Object = *mut lvgl::lv_obj_t;

static METER_LAUNCHES: std::sync::Mutex<Vec<Vec<String>>> = std::sync::Mutex::new(Vec::new());

struct Meter;

impl ExecutableTrait for Meter {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(async move {
            let fail = arguments
                .first()
                .is_some_and(|path| path.ends_with("/alternate"));
            METER_LAUNCHES.lock().unwrap().push(arguments);
            let mut standard = standard;
            standard.error().write(b"meter output").await.unwrap();
            if fail {
                standard.error().write(&[b'x'; 1024]).await.unwrap();
                standard.error().write(b"\xffbroken\0meter").await.unwrap();
                return Err(core::num::NonZeroUsize::new(37).unwrap());
            }
            Ok(())
        })
    }
}

async fn drag(manager: &graphics::Manager, from: Point, to: Point) {
    manager.inject_pointer_move(from).await.unwrap();
    manager.inject_pointer_button(State::Pressed).await.unwrap();
    settle().await;
    manager.inject_pointer_move(to).await.unwrap();
}

async fn release_pointer(manager: &graphics::Manager) {
    manager
        .inject_pointer_button(State::Released)
        .await
        .unwrap();
}

async fn swipe(manager: &graphics::Manager, from: Point, to: Point) {
    drag(manager, from, to).await;
    release_pointer(manager).await;
    settle().await;
}

async fn settle() {
    task::sleep(Duration::from_millis(100)).await;
}

async fn wait_for_close_request(
    manager: &graphics::Manager,
    window: &mut graphics::OwnedWindow,
    phase: &str,
) {
    wait_for(phase, async || {
        manager
            .with_lvgl(|lvgl| {
                Ok(core::iter::from_fn(|| window.pop_event(lvgl))
                    .any(|event| event.code == EventKind::CloseRequested)
                    .then_some(()))
            })
            .await
            .unwrap()
    })
    .await;
}

#[cfg(feature = "application-failures")]
unsafe fn dialog_backdrop() -> Object {
    // SAFETY: the caller holds the graphics lock over the active screen.
    unsafe {
        lvgl::lv_obj_get_child_by_type(
            lvgl::lv_screen_active(),
            0,
            &raw const lvgl::lv_msgbox_backdrop_class,
        )
    }
}

#[cfg(feature = "application-failures")]
async fn wait_for_dialog(manager: &graphics::Manager, visible: bool, phase: &str) {
    wait_for_graphics(manager, phase, || {
        // SAFETY: wait_for_graphics holds the graphics lock.
        (unsafe { dialog_backdrop().is_null() } != visible).then_some(())
    })
    .await;
}

/// Swipe up from the bottom edge and hold still until the overview starts.
async fn swipe_and_hold(manager: &graphics::Manager, from: Point, to: Point) {
    drag(manager, from, to).await;
    task::sleep(Duration::from_millis(450)).await;
    release_pointer(manager).await;
}

/// The first scrollable child: the page carousel of the desk panel or the
/// card carousel of the overview panel.
unsafe fn carousel(panel: Object) -> Object {
    // SAFETY: the caller passes a live panel under the graphics lock.
    unsafe {
        (0..lvgl::lv_obj_get_child_count(panel) as i32)
            .map(|index| lvgl::lv_obj_get_child(panel, index))
            .find(|&child| lvgl::lv_obj_has_flag(child, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLL_ONE))
            .unwrap()
    }
}

unsafe fn visible(object: Object) -> bool {
    // SAFETY: the caller passes a live object under the graphics lock.
    unsafe { !lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) }
}

async fn wait_for_windows(
    manager: &graphics::Manager,
    first: Object,
    second: Object,
    first_visible: bool,
) {
    for _ in 0..40 {
        let started = manager
            .lock_function_sync(|| {
                // SAFETY: the caller keeps both windows live while it waits.
                Ok(unsafe { visible(first) == first_visible && visible(second) })
            })
            .unwrap();
        if started {
            return;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    panic!("The two windows did not reach the expected visibility");
}

#[task::test]
async fn desktop_pages_open_windows_and_close_requests() {
    let standard = testing::initialize(true, false).await;
    // The first boot assistant has its own tests: mark it as closed.
    #[cfg(feature = "first-boot-assistant")]
    xila::virtual_file_system::File::write_to_path(
        standard.context.virtual_file_system,
        standard
            .context
            .task_manager
            .get_current_task_identifier()
            .await,
        settings::FIRST_BOOT_MARKER_PATH,
        b"done",
    )
    .await
    .unwrap();
    let context = standard.context;
    let current_task = context.task_manager.get_current_task_identifier().await;
    let file_system = context.virtual_file_system;
    mount_executables!(
        context,
        file_system,
        current_task,
        &[
            (
                &"/applications/executables/graphical_shell",
                ShellExecutable
            ),
            (&"/applications/executables/meter", Meter),
            // A shortcut of a bundle can start the runner, but not the meter.
            (&"/applications/executables/wasm", Meter),
        ]
    )
    .await
    .unwrap();

    for directory in [
        "/configuration/shared",
        "/configuration/shared/applications",
        "/configuration/shared/applications/shortcuts",
    ] {
        match file_system.create_directory(current_task, &directory).await {
            Ok(()) | Err(xila::io_error::Kind::AlreadyExists) => {}
            Err(error) => panic!("Could not create shortcut directory: {error:?}"),
        }
    }
    for index in 0..40 {
        let path = format!("/configuration/shared/applications/shortcuts/meter{index}.json");
        let shortcut = format!(
            r#"{{"name":"Meter {index}","command":"/applications/executables/meter","arguments":[],"terminal":false,"icon_string":"M","icon_color":[0,64,160]}}"#
        );
        File::write_to_path(
            file_system,
            current_task,
            path.as_str(),
            shortcut.as_bytes(),
        )
        .await
        .unwrap();
    }
    for directory in [
        "/applications/bundles",
        "/applications/bundles/example.tools.first",
        "/applications/bundles/example.tools.first/shortcuts",
        "/applications/bundles/example.tools.second",
        "/applications/bundles/example.tools.second/shortcuts",
        "/applications/bundles/example.tools.empty",
    ] {
        match file_system.create_directory(current_task, &directory).await {
            Ok(()) | Err(xila::io_error::Kind::AlreadyExists) => {}
            Err(error) => panic!("Could not create {directory}: {error:?}"),
        }
    }

    for (path, name, argument, length) in [
        ("first/shortcuts/main.json", "A meter", "main", Some(2048)),
        ("second/shortcuts/main.json", "A meter", "main", None),
        (
            "first/shortcuts/alternate.json",
            "Alternate meter",
            "alternate",
            None,
        ),
        (
            "first/shortcuts/oversized.json",
            "A bad meter",
            "oversized",
            Some(2049),
        ),
        ("empty/shortcut.json", "A legacy meter", "legacy", None),
    ] {
        let path = format!("/applications/bundles/example.tools.{path}");
        let mut bytes = format!(
            r#"{{"name":"{name}","command":"/applications/executables/wasm","arguments":["@bundle/{argument}"],"terminal":false,"icon_string":"M","icon_color":[0,64,160]}}"#
        ).into_bytes();
        if let Some(length) = length {
            bytes.resize(length, b' ');
        }
        File::write_to_path(file_system, current_task, path.as_str(), &bytes)
            .await
            .unwrap();
    }

    // A bundle shortcut whose command does not exist: the launch itself fails.
    // Its short name sorts after "Alternate meter", so the buttons 0..2 that
    // the loop above clicks stay unchanged.
    File::write_to_path(
        file_system,
        current_task,
        "/applications/bundles/example.tools.first/shortcuts/missing.json",
        br#"{"name":"B miss","command":"@bundle/missing","arguments":["@bundle/missing"],"terminal":false,"icon_string":"M","icon_color":[0,64,160]}"#,
    )
    .await
    .unwrap();

    let manager = graphics::ffi_manager();
    manager
        .lock_function_sync(|| {
            // SAFETY: the manager owns the display and the lock covers resize.
            unsafe { lvgl::lv_display_set_resolution(lvgl::lv_display_get_default(), 320, 240) };
            Ok(())
        })
        .unwrap();
    let shell = executable::execute(
        context,
        "/applications/executables/graphical_shell",
        vec![],
        standard,
        None,
    )
    .await
    .unwrap();
    settle().await;
    let (body, login_button) = manager
        .lock_function_sync(|| {
            // SAFETY: the shell has built the login tree under this lock.
            unsafe {
                let body = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), 1);
                let login = lvgl::lv_obj_get_child(body, 0);
                let card = lvgl::lv_obj_get_child(login, 0);
                let username =
                    lvgl::lv_obj_get_child_by_type(card, 0, &raw const lvgl::lv_textarea_class);
                let password =
                    lvgl::lv_obj_get_child_by_type(card, 1, &raw const lvgl::lv_textarea_class);
                let button =
                    lvgl::lv_obj_get_child_by_type(card, 0, &raw const lvgl::lv_button_class);
                assert!(!username.is_null() && !password.is_null() && !button.is_null());
                let administrator_password =
                    std::ffi::CString::new(testing::administrator_password()).unwrap();
                lvgl::lv_textarea_set_text(username, c"administrator".as_ptr());
                lvgl::lv_textarea_set_text(password, administrator_password.as_ptr());
                lvgl::lv_obj_update_layout(button);
                let mut area = lvgl::lv_area_t::default();
                lvgl::lv_obj_get_coords(button, &mut area);
                Ok((
                    body,
                    Point::new(
                        ((area.x1 + area.x2) / 2) as i16,
                        ((area.y1 + area.y2) / 2) as i16,
                    ),
                ))
            }
        })
        .unwrap();
    manager.inject_pointer_click(login_button).await.unwrap();
    let desk = wait_for_graphics(manager, "the desktop shortcuts to load", || {
        assert!(
            !shell.is_finished(),
            "Graphical login exited before opening the desktop"
        );
        // SAFETY: the lock protects the screen and its descendants.
        unsafe {
            let current = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), 1);
            assert_eq!(current, body, "body changed during login");
            let desk = lvgl::lv_obj_get_child(body, 0);
            if desk.is_null() || graphics::Window::from_raw(desk).is_some() {
                return None;
            }
            let pages = carousel(lvgl::lv_obj_get_child(desk, 0));
            let page_count = lvgl::lv_obj_get_child_count(pages);
            let shortcuts = (0..page_count)
                .map(|index| {
                    lvgl::lv_obj_get_child_count(lvgl::lv_obj_get_child(pages, index as i32))
                })
                .sum::<u32>();
            if page_count < 2 || shortcuts != 32 {
                return None;
            }
            assert!(visible(pages));
            assert!(
                !visible(lvgl::lv_obj_get_child(desk, 1)),
                "the overview is visible"
            );
            Some(desk)
        }
    })
    .await;

    for (index, argument) in [
        "/applications/bundles/example.tools.first/main",
        "/applications/bundles/example.tools.second/main",
        "/applications/bundles/example.tools.first/alternate",
    ]
    .into_iter()
    .enumerate()
    {
        let point = manager
            .lock_function_sync(|| {
                // SAFETY: the desktop owns the page and its buttons.
                unsafe {
                    let pages = carousel(lvgl::lv_obj_get_child(desk, 0));
                    let page = lvgl::lv_obj_get_child(pages, 0);
                    let button = lvgl::lv_obj_get_child(page, index as i32);
                    let mut area = lvgl::lv_area_t::default();
                    lvgl::lv_obj_get_coords(button, &mut area);
                    Ok(Point::new(
                        ((area.x1 + area.x2) / 2) as i16,
                        ((area.y1 + area.y2) / 2) as i16,
                    ))
                }
            })
            .unwrap();
        manager.inject_pointer_click(point).await.unwrap();
        let arguments = wait_for("the meter shortcut to launch", async || {
            METER_LAUNCHES.lock().unwrap().get(index).cloned()
        })
        .await;
        assert_eq!(arguments, [argument]);
        #[cfg(feature = "application-failures")]
        {
            if index < 2 {
                observe_unchanged(async || {
                    manager
                        .lock_function(|| {
                            // SAFETY: the lock protects the screen and its dialogs.
                            assert!(
                                unsafe { dialog_backdrop() }.is_null(),
                                "A successful exit opened a dialog"
                            );
                            Ok(())
                        })
                        .await
                        .unwrap();
                })
                .await;
                continue;
            }
            wait_for_dialog(manager, true, "the application failure dialog").await;
            manager
                .lock_function_sync(|| {
                    // SAFETY: the lock protects the screen, the dialog and its labels.
                    unsafe {
                        let backdrop = dialog_backdrop();
                        assert!(!backdrop.is_null());
                        let dialog = lvgl::lv_obj_get_child(backdrop, 0);
                        let title = lvgl::lv_msgbox_get_title(dialog);
                        let content = lvgl::lv_msgbox_get_content(dialog);
                        let label = lvgl::lv_obj_get_child(content, 0);
                        assert_eq!(
                            core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(title)),
                            c"Alternate meter"
                        );
                        let text = core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(label))
                            .to_str()
                            .unwrap();
                        assert!(text.ends_with("?brokenmeter\nExit status: 37"));
                        assert!(lvgl::lv_obj_get_scroll_bottom(content) <= 0);
                        assert!(!text.contains("meter output"));
                    }
                    Ok(())
                })
                .unwrap();
            manager.inject_key_press(Key::Enter).await.unwrap();
            wait_for_dialog(
                manager,
                false,
                "Enter to close the application failure dialog",
            )
            .await;
        }
    }
    METER_LAUNCHES.lock().unwrap().clear();

    #[cfg(feature = "application-failures")]
    {
        // A launch that fails before the application starts opens a dialog,
        // and Enter closes it.
        let point = manager
            .lock_function_sync(|| {
                // SAFETY: the lock protects the desk pages, their buttons and labels.
                unsafe {
                    let pages = carousel(lvgl::lv_obj_get_child(desk, 0));
                    for page_index in 0..lvgl::lv_obj_get_child_count(pages) as i32 {
                        let page = lvgl::lv_obj_get_child(pages, page_index);
                        for button_index in 0..lvgl::lv_obj_get_child_count(page) as i32 {
                            let button = lvgl::lv_obj_get_child(page, button_index);
                            for child_index in 0..lvgl::lv_obj_get_child_count(button) as i32 {
                                let child = lvgl::lv_obj_get_child(button, child_index);
                                if lvgl::lv_obj_check_type(child, &raw const lvgl::lv_label_class)
                                    && core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(child))
                                        == c"B miss"
                                {
                                    let mut area = lvgl::lv_area_t::default();
                                    lvgl::lv_obj_get_coords(button, &mut area);
                                    return Ok(Point::new(
                                        ((area.x1 + area.x2) / 2) as i16,
                                        ((area.y1 + area.y2) / 2) as i16,
                                    ));
                                }
                            }
                        }
                    }
                    panic!("the missing meter shortcut has no button");
                }
            })
            .unwrap();
        manager.inject_pointer_click(point).await.unwrap();
        wait_for_dialog(manager, true, "the launch failure dialog").await;
        manager
            .lock_function_sync(|| {
                // SAFETY: the lock protects the screen, the dialog and its labels.
                unsafe {
                    let backdrop = dialog_backdrop();
                    assert!(!backdrop.is_null(), "A failed launch opened no dialog");
                    let dialog = lvgl::lv_obj_get_child(backdrop, 0);
                    let title = lvgl::lv_msgbox_get_title(dialog);
                    assert_eq!(
                        core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(title)),
                        c"B miss"
                    );
                }
                Ok(())
            })
            .unwrap();
        manager.inject_key_press(Key::Enter).await.unwrap();
        wait_for_dialog(manager, false, "Enter to close the launch failure dialog").await;
    }

    swipe(manager, Point::new(290, 100), Point::new(36, 100)).await;
    wait_for_graphics(manager, "the shortcut carousel to snap to a page", || {
        // SAFETY: the desk owns the carousel and the lock protects it.
        unsafe {
            let pages = carousel(lvgl::lv_obj_get_child(desk, 0));
            let scroll = lvgl::lv_obj_get_scroll_x(pages);
            let width = lvgl::lv_obj_get_width(pages);
            (scroll >= width && scroll % width == 0 && lvgl::lv_anim_count_running() == 0)
                .then_some(())
        }
    })
    .await;

    manager.inject_key_press(Key::Right).await.unwrap();
    settle().await;
    manager.inject_key_press(Key::Enter).await.unwrap();
    wait_for("Enter to launch a shortcut on the next page", async || {
        (!METER_LAUNCHES.lock().unwrap().is_empty()).then_some(())
    })
    .await;

    let mut first = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    let mut second = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    let mut third = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    let windows = [first.as_object(), second.as_object(), third.as_object()];
    let active = async |window: Object, phase: &str| {
        wait_for_graphics(manager, phase, || {
            // SAFETY: the test owns the live windows and holds the lock.
            unsafe {
                lvgl::lv_obj_update_layout(body);
                if lvgl::lv_anim_count_running() != 0
                    || (!window.is_null() && !visible(window))
                    || windows
                        .iter()
                        .any(|&object| visible(object) != (object == window))
                {
                    return None;
                }
                for object in windows {
                    // A hidden window must return to its original position.
                    assert_eq!(lvgl::lv_obj_get_x(object), 0, "{phase}: window {object:p}");
                    assert_eq!(lvgl::lv_obj_get_y(object), 0, "{phase}: window {object:p}");
                    assert_eq!(lvgl::lv_obj_get_width(object), lvgl::lv_obj_get_width(body));
                    // The home indicator area stays below the window.
                    let reserve = lvgl::lv_obj_get_height(body) - lvgl::lv_obj_get_height(object);
                    assert_eq!(
                        reserve,
                        graphical_shell::navigation_height(),
                        "{phase}: reserve"
                    );
                }
                Some(())
            }
        })
        .await;
    };

    active(third.as_object(), "the initial window").await;
    let input = manager
        .lock_function_sync(|| {
            // SAFETY: third owns the text area and the graphics lock covers focus.
            unsafe {
                let input = lvgl::lv_textarea_create(third.as_object());
                lvgl::lv_textarea_set_one_line(input, true);
                lvgl::lv_textarea_set_text(input, c"word".as_ptr());
                lvgl::lv_textarea_set_cursor_pos(input, 4);
                lvgl::lv_group_focus_obj(input);
                Ok(input)
            }
        })
        .unwrap();
    manager.inject_key_press(Key::Home).await.unwrap();
    settle().await;
    manager
        .lock_function_sync(|| {
            // SAFETY: third still owns the live text area.
            unsafe {
                assert_eq!(lvgl::lv_textarea_get_cursor_pos(input), 0);
                lvgl::lv_obj_delete(input);
            }
            Ok(())
        })
        .unwrap();

    active(third.as_object(), "the window to keep text focus").await;

    // The status bar shows the name of the window in front, and nothing for
    // the desk or for a window without a name.
    let title = async |expected: &core::ffi::CStr, phase: &str| {
        wait_for_graphics(manager, phase, || {
            // SAFETY: the shell keeps the status bar, whose first child is the
            // title, and the lock is held.
            unsafe {
                let bar = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), 0);
                let title = lvgl::lv_obj_get_child(bar, 0);
                let text = core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(title));
                (text == expected).then_some(())
            }
        })
        .await;
    };
    title(c"", "no title for a window without a name").await;
    manager
        .with_lvgl(|lvgl| {
            second.set_application_name(lvgl, "Second");
            third.set_application_name(lvgl, "Third");
            Ok(())
        })
        .await
        .unwrap();
    title(c"Third", "the title of a late name").await;

    swipe(manager, Point::new(200, 237), Point::new(90, 237)).await;
    active(second.as_object(), "first switch").await;
    title(c"Second", "the title of the second window").await;
    manager.inject_key_press(Key::Next).await.unwrap();
    active(third.as_object(), "older window").await;
    title(c"Third", "the title of the older window").await;
    manager.inject_key_press(Key::Previous).await.unwrap();
    active(first.as_object(), "newer window").await;
    title(c"", "no title after a window with a name").await;

    manager
        .with_lvgl(|lvgl| {
            first.set_application_name(lvgl, "First");
            Ok(())
        })
        .await
        .unwrap();
    title(c"First", "the title before the desk").await;
    // A change of name sends no window event.
    for (name, expected) in [
        ("Renamed", c"Renamed"),
        ("", c""),
        ("Renamed", c"Renamed"),
        ("a\0b", c""),
        ("First", c"First"),
    ] {
        manager
            .with_lvgl(|lvgl| {
                first.set_application_name(lvgl, name);
                Ok(())
            })
            .await
            .unwrap();
        title(expected, "the title after a change of name").await;
    }
    manager.inject_key_press(Key::Home).await.unwrap();
    active(null_mut(), "home to desk").await;
    title(c"", "no title for the desk").await;

    // A vertical drag on the desk pulls the overview up, and a drag down
    // on the overview returns to the desk.
    let overview = async |shown: bool, phase: &str| {
        wait_for_graphics(manager, phase, || {
            // SAFETY: the desk owns the overview panel and its cards.
            unsafe {
                let panel = lvgl::lv_obj_get_child(desk, 1);
                if visible(panel) != shown || lvgl::lv_anim_count_running() != 0 {
                    return None;
                }
                if shown {
                    let cards = carousel(panel);
                    if lvgl::lv_obj_get_y(panel) != 0 || lvgl::lv_obj_get_child_count(cards) != 3 {
                        return None;
                    }
                }
                Some(())
            }
        })
        .await;
    };
    swipe(manager, Point::new(160, 150), Point::new(160, 60)).await;
    overview(true, "pull the overview up").await;
    swipe(manager, Point::new(160, 60), Point::new(160, 180)).await;
    overview(false, "pull the overview down").await;
    drag(manager, Point::new(160, 150), Point::new(160, 130)).await;
    wait_for_graphics(manager, "the short pull to move the overview", || {
        // SAFETY: the desk owns the overview panel.
        unsafe {
            let panel = lvgl::lv_obj_get_child(desk, 1);
            (visible(panel) && lvgl::lv_obj_get_y(panel) > 0).then_some(())
        }
    })
    .await;
    release_pointer(manager).await;
    overview(false, "short pull returns").await;
    active(null_mut(), "desk after the pulls").await;

    manager.inject_key_press(Key::Delete).await.unwrap();
    observe_unchanged(async || {
        manager
            .with_lvgl(|lvgl| {
                assert!(
                    !core::iter::from_fn(|| first.pop_event(lvgl))
                        .any(|event| event.code == EventKind::CloseRequested),
                    "Delete requested a close from the desk"
                );
                Ok(())
            })
            .await
            .unwrap();
    })
    .await;
    manager.inject_key_press(Key::Next).await.unwrap();
    active(first.as_object(), "resume from desk").await;

    swipe(manager, Point::new(150, 237), Point::new(150, 130)).await;
    active(null_mut(), "lift to the desk").await;
    overview(false, "lift to the desk").await;
    manager.inject_key_press(Key::Escape).await.unwrap();
    active(first.as_object(), "escape from the desk").await;
    drag(manager, Point::new(150, 237), Point::new(150, 225)).await;
    wait_for_graphics(manager, "the short lift to move the window", || {
        // SAFETY: the test owns the first window.
        unsafe { (lvgl::lv_obj_get_y(first.as_object()) < 0).then_some(()) }
    })
    .await;
    release_pointer(manager).await;
    wait_for_graphics(manager, "the window to return after the short lift", || {
        // SAFETY: the test owns the first window.
        unsafe { (lvgl::lv_obj_get_y(first.as_object()) == 0).then_some(()) }
    })
    .await;
    active(first.as_object(), "short lift returns").await;

    // A tap on the home indicator shows the desk. A tap beside it, or on the
    // window above it, does not.
    for (x, y) in [(40, 233), (160, 222)] {
        manager
            .inject_pointer_click(Point::new(x, y))
            .await
            .unwrap();
        observe_unchanged(async || {
            active(first.as_object(), "tap beside the home indicator").await;
        })
        .await;
    }
    manager
        .inject_pointer_click(Point::new(160, 233))
        .await
        .unwrap();
    active(null_mut(), "tap on the home indicator").await;
    overview(false, "tap on the home indicator").await;
    manager.inject_key_press(Key::Escape).await.unwrap();
    active(first.as_object(), "escape after the tap").await;

    swipe_and_hold(manager, Point::new(150, 237), Point::new(150, 170)).await;
    active(null_mut(), "overview").await;
    overview(true, "hold opens the overview").await;
    let card_position = |index: i32, window_identifier: usize| {
        manager
            .lock_function_sync(|| {
                // SAFETY: the overview owns the carousel and its card objects.
                unsafe {
                    let cards = carousel(lvgl::lv_obj_get_child(desk, 1));
                    assert!(visible(cards));
                    assert_eq!(lvgl::lv_obj_get_child_count(cards), 3);
                    let card = lvgl::lv_obj_get_child(cards, index);
                    assert_eq!(lvgl::lv_obj_get_user_data(card) as usize, window_identifier);
                    let mut area = lvgl::lv_area_t::default();
                    lvgl::lv_obj_get_coords(card, &mut area);
                    Ok(Point::new(
                        ((area.x1 + area.x2) / 2) as i16,
                        ((area.y1 + area.y2) / 2) as i16,
                    ))
                }
            })
            .unwrap()
    };
    // A horizontal drag brings the next card to the center, and back.
    let height = card_position(0, first.get_identifier()).get_y();
    for (index, from, to) in [(1, 250, 60), (0, 60, 250)] {
        swipe(manager, Point::new(from, height), Point::new(to, height)).await;
        wait_for_graphics(manager, "the dragged card to stop at the center", || {
            // SAFETY: the overview owns the carousel and its card objects.
            unsafe {
                let cards = carousel(lvgl::lv_obj_get_child(desk, 1));
                let (mut area, mut card) = Default::default();
                lvgl::lv_obj_get_coords(cards, &mut area);
                lvgl::lv_obj_get_coords(lvgl::lv_obj_get_child(cards, index), &mut card);
                let distance = card.x1 + card.x2 - area.x1 - area.x2;
                (distance.abs() <= 2 && lvgl::lv_anim_count_running() == 0).then_some(())
            }
        })
        .await;
    }
    let third_card = card_position(1, third.get_identifier());
    swipe(
        manager,
        third_card,
        Point::new(third_card.get_x(), third_card.get_y() - 90),
    )
    .await;
    wait_for_close_request(manager, &mut third, "the third window close request").await;

    // The third window refuses to close: its card slides back.
    wait_for_graphics(manager, "the third card to slide back", || {
        // SAFETY: the overview owns the carousel and its card objects.
        unsafe {
            let cards = carousel(lvgl::lv_obj_get_child(desk, 1));
            let card = lvgl::lv_obj_get_child(cards, 1);
            (lvgl::lv_anim_count_running() == 0
                && lvgl::lv_obj_get_style_translate_y(card, lvgl::LV_PART_MAIN) == 0
                && lvgl::lv_obj_get_style_opa(card, lvgl::LV_PART_MAIN) == 255)
                .then_some(())
        }
    })
    .await;

    let selected = card_position(0, first.get_identifier());
    manager.inject_pointer_click(selected).await.unwrap();
    active(first.as_object(), "open overview card").await;

    manager.inject_key_press(Key::End).await.unwrap();
    overview(true, "the overview to open after End").await;
    // The animation can finish while the desk still prepares the cards.
    wait_for_graphics(manager, "the first window card to receive focus", || {
        // SAFETY: the desktop owns the overview and its keyboard group.
        unsafe {
            let cards = carousel(lvgl::lv_obj_get_child(desk, 1));
            let card = lvgl::lv_obj_get_child(cards, 0);
            if card.is_null() {
                return None;
            }
            let group = lvgl::lv_obj_get_group(card);
            (!group.is_null()
                && lvgl::lv_group_get_focused(group) == card
                && lvgl::lv_obj_get_user_data(card) as usize == first.get_identifier())
            .then_some(())
        }
    })
    .await;
    manager.inject_key_press(Key::Backspace).await.unwrap();
    wait_for_close_request(manager, &mut first, "the first window close request").await;
    manager.inject_key_press(Key::Escape).await.unwrap();
    active(first.as_object(), "escape overview").await;

    let fourth = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    manager.inject_key_press(Key::Next).await.unwrap();
    wait_for_windows(manager, fourth.as_object(), first.as_object(), true).await;
    drop(fourth);
    active(first.as_object(), "close during slide").await;

    manager.inject_key_press(Key::Next).await.unwrap();
    wait_for_windows(manager, first.as_object(), third.as_object(), true).await;
    manager
        .inject_pointer_move(Point::new(100, 237))
        .await
        .unwrap();
    manager.inject_pointer_button(State::Pressed).await.unwrap();
    wait_for_windows(manager, first.as_object(), third.as_object(), false).await;
    active(third.as_object(), "slide ends during press").await;
    manager
        .inject_pointer_move(Point::new(35, 237))
        .await
        .unwrap();
    release_pointer(manager).await;
    active(first.as_object(), "gesture started during slide").await;

    // The lifted window closes while the finger is down: the gesture ends,
    // so a hold does not open the overview and the next window returns.
    let fifth = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    active(fifth.as_object(), "the fifth window to open").await;
    drag(manager, Point::new(150, 237), Point::new(150, 170)).await;
    wait_for_graphics(manager, "the fifth window to lift", || {
        // SAFETY: the test still owns the fifth window.
        unsafe { (lvgl::lv_obj_get_y(fifth.as_object()) < 0).then_some(()) }
    })
    .await;
    drop(fifth);
    task::sleep(Duration::from_millis(450)).await;
    manager
        .inject_pointer_move(Point::new(150, 235))
        .await
        .unwrap();
    release_pointer(manager).await;
    observe_unchanged(async || {
        manager
            .lock_function(|| {
                // SAFETY: the desk owns the overview panel.
                let shown = unsafe { visible(lvgl::lv_obj_get_child(desk, 1)) };
                assert!(!shown, "The overview opened after the lifted window closed");
                Ok(())
            })
            .await
            .unwrap();
    })
    .await;
    active(first.as_object(), "window closed during a lift").await;

    // The front window closes during the slide that follows a hold: the
    // overview still finishes its slide.
    let sixth = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    active(sixth.as_object(), "the sixth window to open").await;
    manager
        .inject_pointer_move(Point::new(150, 237))
        .await
        .unwrap();
    manager.inject_pointer_button(State::Pressed).await.unwrap();
    settle().await;
    manager
        .inject_pointer_move(Point::new(150, 120))
        .await
        .unwrap();
    task::sleep(Duration::from_millis(450)).await;
    manager
        .inject_pointer_button(State::Released)
        .await
        .unwrap();
    task::sleep(Duration::from_millis(120)).await;
    drop(sixth);
    overview(true, "window closed after a hold").await;
    manager.inject_key_press(Key::Escape).await.unwrap();
    active(first.as_object(), "Escape to return to the first window").await;

    // A display too small for the strip: the strip has no icon, and the
    // keys reach only visible shortcuts.
    manager
        .lock_function_sync(|| {
            // SAFETY: the manager owns the display and the lock covers resize.
            unsafe { lvgl::lv_display_set_resolution(lvgl::lv_display_get_default(), 160, 100) };
            Ok(())
        })
        .unwrap();
    manager.inject_key_press(Key::Home).await.unwrap();
    active(null_mut(), "Home to return to the resized desk").await;
    wait_for_graphics(
        manager,
        "the shortcuts and strip to fit the resized desk",
        || {
            // SAFETY: the desk owns the strip and its shortcut carousel.
            unsafe {
                let panel = lvgl::lv_obj_get_child(desk, 0);
                let pages = carousel(panel);
                let strip = lvgl::lv_obj_get_child(panel, lvgl::lv_obj_get_index(pages) + 1);
                (lvgl::lv_obj_get_child_count(pages) != 0 && !visible(strip)).then_some(())
            }
        },
    )
    .await;
    let shortcut_focus = async |previous: Object| {
        wait_for_graphics(
            manager,
            "a shortcut to receive focus on the resized desk",
            || {
                // SAFETY: the desk owns its panel, the strip and the keyboard group.
                unsafe {
                    let panel = lvgl::lv_obj_get_child(desk, 0);
                    let pages = carousel(panel);
                    let strip = lvgl::lv_obj_get_child(panel, lvgl::lv_obj_get_index(pages) + 1);
                    assert!(!visible(strip), "the strip is visible at 160 by 100 pixels");
                    assert_eq!(lvgl::lv_obj_get_child_count(strip), 0);
                    let mut device = lvgl::lv_indev_get_next(null_mut());
                    while !device.is_null() {
                        let group = lvgl::lv_indev_get_group(device);
                        if !group.is_null() {
                            let focused = lvgl::lv_group_get_focused(group);
                            if !focused.is_null() && focused != previous {
                                assert_eq!(
                                    lvgl::lv_obj_get_parent(lvgl::lv_obj_get_parent(focused)),
                                    pages,
                                    "the focus is outside the shortcut pages"
                                );
                                return Some(focused);
                            }
                        }
                        device = lvgl::lv_indev_get_next(device);
                    }
                    None
                }
            },
        )
        .await
    };
    let mut focused = shortcut_focus(null_mut()).await;
    // Visit the shortcuts, then activate the focus: no window opens.
    for _ in 0..24 {
        manager.inject_key_press(Key::Right).await.unwrap();
        focused = shortcut_focus(focused).await;
    }
    let launch_count = METER_LAUNCHES.lock().unwrap().len();
    manager.inject_key_press(Key::Enter).await.unwrap();
    wait_for(
        "Enter to launch a shortcut on the resized desk",
        async || (METER_LAUNCHES.lock().unwrap().len() > launch_count).then_some(()),
    )
    .await;
    observe_unchanged(async || {
        manager
            .lock_function(|| {
                // SAFETY: the desk panel stays live throughout the test.
                assert!(
                    unsafe { visible(desk) },
                    "Enter opened a window on the resized desk"
                );
                Ok(())
            })
            .await
            .unwrap();
    })
    .await;
    shortcut_focus(null_mut()).await;
    active(null_mut(), "enter at 160 by 100 pixels").await;
}
