#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

//! A device with a keypad and no touch screen or mouse must always reach the
//! desk, and a Core modal must keep the keypad shortcuts that it needs.

testing_support::instantiate_global_allocator!();

use core::{ptr::null_mut, time::Duration};
use device::screen::Point;
use graphical_shell::ShellExecutable;
use xila::{
    executable::{self, mount_executables},
    graphics::{
        self,
        input::Key,
        lvgl,
        modal_dialog::{Dialog, DialogOptions, DialogStatus},
    },
    task,
};

type Object = *mut lvgl::lv_obj_t;
type Group = *mut lvgl::lv_group_t;

async fn settle() {
    task::sleep(Duration::from_millis(300)).await;
}

async fn press(manager: &graphics::Manager, key: Key) {
    manager.inject_key_press(key).await.unwrap();
    settle().await;
}

fn shown(manager: &graphics::Manager, window: Object) -> bool {
    manager
        .lock_function_sync(|| {
            // SAFETY: the caller keeps the window live under the graphics lock.
            Ok(unsafe { !lvgl::lv_obj_has_flag(window, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) })
        })
        .unwrap()
}

/// The group of the keypad. The graphics manager has one keypad.
fn keypad_group(manager: &graphics::Manager) -> Group {
    manager
        .lock_function_sync(|| {
            // SAFETY: the lock protects the input device list.
            unsafe {
                let mut device = lvgl::lv_indev_get_next(null_mut());
                while !device.is_null() {
                    if lvgl::lv_indev_get_type(device) == lvgl::lv_indev_type_t_LV_INDEV_TYPE_KEYPAD
                    {
                        return Ok(lvgl::lv_indev_get_group(device));
                    }
                    device = lvgl::lv_indev_get_next(device);
                }
            }
            panic!("The graphics manager has no keypad");
        })
        .unwrap()
}

fn default_group(manager: &graphics::Manager) -> Group {
    manager
        // SAFETY: the lock protects the default group.
        .lock_function_sync(|| Ok(unsafe { lvgl::lv_group_get_default() }))
        .unwrap()
}

fn cursor(manager: &graphics::Manager, input: Object) -> u32 {
    manager
        .lock_function_sync(|| {
            // SAFETY: the test keeps the text input live under the lock.
            Ok(unsafe { lvgl::lv_textarea_get_cursor_pos(input) })
        })
        .unwrap()
}

fn set_text(manager: &graphics::Manager, input: Object, text: &core::ffi::CStr, position: i32) {
    manager
        .lock_function_sync(|| {
            // SAFETY: the test keeps the text input live under the lock.
            unsafe {
                lvgl::lv_textarea_set_text(input, text.as_ptr());
                lvgl::lv_textarea_set_cursor_pos(input, position);
                lvgl::lv_group_focus_obj(input);
            }
            Ok(())
        })
        .unwrap();
}

async fn open_dialog(manager: &graphics::Manager) -> Dialog {
    manager
        .with_lvgl(|session| {
            // SAFETY: the session holds the lock and the screen is live.
            unsafe {
                Dialog::create(
                    session,
                    lvgl::lv_screen_active(),
                    DialogOptions {
                        title: c"Dialog",
                        message: c"Close this dialog.",
                        buttons: &[c"Close"],
                        destructive: false,
                    },
                )
            }
        })
        .await
        .unwrap()
}

async fn dialog_status(manager: &graphics::Manager, dialog: &Dialog) -> DialogStatus {
    manager
        .with_lvgl(|session| Ok(dialog.get_status(session)))
        .await
        .unwrap()
}

#[task::test]
async fn keypad_reaches_the_desk_and_modals_keep_their_shortcuts() {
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
        &[(
            &"/applications/executables/graphical_shell",
            ShellExecutable
        )]
    )
    .await
    .unwrap();
    for directory in [
        "/configuration/shared",
        "/configuration/shared/applications",
        "/configuration/shared/applications/shortcuts",
        "/applications/bundles",
    ] {
        match file_system.create_directory(current_task, &directory).await {
            Ok(()) | Err(xila::io_error::Kind::AlreadyExists) => {}
            Err(error) => panic!("Could not create {directory}: {error:?}"),
        }
    }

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
    task::sleep(Duration::from_millis(100)).await;
    let login_button = manager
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
                Ok(Point::new(
                    ((area.x1 + area.x2) / 2) as i16,
                    ((area.y1 + area.y2) / 2) as i16,
                ))
            }
        })
        .unwrap();
    manager.inject_pointer_click(login_button).await.unwrap();
    task::sleep(Duration::from_millis(450)).await;
    assert!(!shell.is_finished(), "The graphical login exited");

    // One application window with a button that has the focus.
    let first = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    let window = first.as_object();
    let button = manager
        .lock_function_sync(|| {
            // SAFETY: the test owns the live window and holds the lock.
            unsafe {
                let button = lvgl::lv_button_create(window);
                lvgl::lv_group_focus_obj(button);
                Ok(button)
            }
        })
        .unwrap();
    settle().await;
    assert!(shown(manager, window), "the application is in front");
    assert_eq!(keypad_group(manager), default_group(manager));

    // A focused button keeps no key from the shell: Home shows the desk.
    press(manager, Key::Home).await;
    assert!(!shown(manager, window), "Home shows the desk");
    let shell_group = keypad_group(manager);
    assert_ne!(shell_group, default_group(manager));
    assert!(!shell_group.is_null());
    press(manager, Key::Escape).await;
    assert!(shown(manager, window), "Escape returns to the application");
    assert_eq!(keypad_group(manager), default_group(manager));
    // The button still has the focus: the keypad works in the application.
    manager
        .lock_function_sync(|| {
            // SAFETY: the test owns the live button and holds the lock.
            assert_eq!(
                unsafe { lvgl::lv_group_get_focused(lvgl::lv_group_get_default()) },
                button
            );
            Ok(())
        })
        .unwrap();
    press(manager, Key::End).await;
    assert!(!shown(manager, window), "End shows the overview");
    press(manager, Key::Escape).await;
    assert!(shown(manager, window), "Escape leaves the overview");

    // A text input keeps Home and End while the key moves the cursor. At the
    // start or the end of the text the shell takes the key.
    let input = manager
        .lock_function_sync(|| {
            // SAFETY: the test owns the live window and holds the lock.
            Ok(unsafe { lvgl::lv_textarea_create(window) })
        })
        .unwrap();
    set_text(manager, input, c"wörd", 3);
    press(manager, Key::Home).await;
    assert!(shown(manager, window), "Home moves the cursor");
    assert_eq!(cursor(manager, input), 0);
    press(manager, Key::End).await;
    assert!(shown(manager, window), "End moves the cursor");
    assert_eq!(cursor(manager, input), 4, "the cursor counts characters");
    press(manager, Key::End).await;
    assert!(
        !shown(manager, window),
        "End at the end of the text shows the overview"
    );
    press(manager, Key::Escape).await;
    assert!(shown(manager, window), "Escape leaves the overview");
    set_text(manager, input, c"wörd", 0);
    press(manager, Key::Home).await;
    assert!(
        !shown(manager, window),
        "Home at the start of the text shows the desk"
    );
    press(manager, Key::Escape).await;
    assert!(shown(manager, window), "Escape returns to the application");
    set_text(manager, input, c"", 0);
    press(manager, Key::Home).await;
    assert!(
        !shown(manager, window),
        "Home in an empty input shows the desk"
    );
    manager
        .lock_function_sync(|| {
            // SAFETY: the test owns the live text input and holds the lock.
            unsafe { lvgl::lv_obj_delete(input) };
            Ok(())
        })
        .unwrap();

    // A modal over the desk keeps Escape. The shell must not take the key,
    // clear the group or hand the keypad back to the desk.
    assert!(!shown(manager, window));
    let shell_group = keypad_group(manager);
    let mut dialog = open_dialog(manager).await;
    let modal_group = keypad_group(manager);
    assert_ne!(modal_group, shell_group);
    assert_ne!(modal_group, default_group(manager));
    assert!(!modal_group.is_null());
    press(manager, Key::Escape).await;
    assert_eq!(
        dialog_status(manager, &dialog).await,
        DialogStatus::Cancelled
    );
    assert!(
        !shown(manager, window),
        "Escape closes the dialog and does not leave the desk"
    );
    assert_eq!(
        keypad_group(manager),
        shell_group,
        "the keypad returns to the desk"
    );

    // Other desk shortcuts also stay with the modal: Enter presses the button.
    manager
        .with_lvgl(|session| {
            dialog.reset(
                session,
                DialogOptions {
                    title: c"Dialog",
                    message: c"Close this dialog.",
                    buttons: &[c"Close"],
                    destructive: false,
                },
            )
        })
        .await
        .unwrap();
    assert_eq!(dialog_status(manager, &dialog).await, DialogStatus::Pending);
    let modal_group = keypad_group(manager);
    assert_ne!(modal_group, shell_group);
    press(manager, Key::Enter).await;
    assert_eq!(
        dialog_status(manager, &dialog).await,
        DialogStatus::Button(0)
    );
    assert!(!shown(manager, window), "Enter does not open a shortcut");
    assert_eq!(keypad_group(manager), shell_group);

    // A window that opens under a modal does not take the keypad from it.
    manager
        .with_lvgl(|session| {
            dialog.reset(
                session,
                DialogOptions {
                    title: c"Dialog",
                    message: c"Close this dialog.",
                    buttons: &[c"Close"],
                    destructive: false,
                },
            )
        })
        .await
        .unwrap();
    let modal_group = keypad_group(manager);
    assert_ne!(modal_group, shell_group);
    let second = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    settle().await;
    assert!(
        shown(manager, second.as_object()),
        "the new application is in front"
    );
    assert_eq!(
        keypad_group(manager),
        modal_group,
        "the window leaves the keypad with the modal"
    );
    press(manager, Key::Escape).await;
    assert_eq!(
        dialog_status(manager, &dialog).await,
        DialogStatus::Cancelled
    );
    assert_eq!(
        keypad_group(manager),
        default_group(manager),
        "the keypad follows the application that opened under the modal"
    );

    manager
        .with_lvgl(|session| {
            dialog.delete(session);
            Ok(())
        })
        .await
        .unwrap();
}
