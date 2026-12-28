extern crate alloc;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[ignore]
#[task::test]
async fn main() {
    testing_support::instantiate_global_allocator!();

    use command_line_shell::ShellExecutable;
    use terminal::TerminalExecutable;
    use xila::executable;
    use xila::executable::mount_executables;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let virtual_file_system = &context.virtual_file_system;

    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[
            (
                &"/applications/executables/terminal",
                TerminalExecutable::new(virtual_file_system, task)
                    .await
                    .unwrap()
            ),
            (
                &"/applications/executables/command_line_shell",
                ShellExecutable
            ),
        ]
    )
    .await
    .unwrap();

    let result = executable::execute(
        context,
        "/applications/executables/terminal",
        vec![],
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    assert!(result == 0);
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn stops_on_a_termination_request() {
    use core::time::Duration;
    use xila::executable::{ExecutableTrait, Standard, mount_executables};
    use xila::file_system::AccessFlags;
    use xila::io_error::Kind;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    mount_executables!(
        context,
        &context.virtual_file_system,
        context.task_manager.get_current_task_identifier().await,
        &[(
            &"/applications/executables/command_line_shell",
            command_line_shell::ShellExecutable
        ),]
    )
    .await
    .unwrap();
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let graphics_manager = xila::graphics::ffi_manager();
    let windows = || graphics_manager.with_lvgl(|lvgl| graphics_manager.get_window_count(lvgl));
    let baseline_windows = windows().await.unwrap();
    let (application, identifier) = task_manager
        .spawn(parent, "Terminal", None, move |_| {
            let future = terminal::TerminalExecutable::main(standard, vec![]);
            // The program keeps this future as long as its window. The future must not hold the
            // standard streams, which an async function stores two times.
            let size = size_of_val(&*future);
            let limit = 2 * size_of::<Standard>();
            assert!(size < limit, "{size} bytes, limit {limit}");
            future
        })
        .await
        .unwrap();
    // Let the application wait for its events.
    task::sleep(Duration::from_millis(500)).await;
    assert!(!application.is_finished());
    // Another program keeps the device open after the application ends.
    let virtual_file_system = &context.virtual_file_system;
    let path = alloc::format!("/devices/terminal_{identifier}");
    let mut device = virtual_file_system
        .open(&path.as_str(), AccessFlags::READ_WRITE.into(), parent)
        .await
        .unwrap();

    task_manager
        .send_signal(identifier, task::signal::Signal::Termination)
        .unwrap();
    // This read waits for input. The end of the application ends it.
    assert_eq!(device.read(&mut [0; 4]).await, Ok(0));
    for _ in 0..500 {
        if application.is_finished() {
            break;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        application.is_finished(),
        "the application ignored the request"
    );
    assert!(application.join().await.is_ok());
    assert_eq!(
        windows().await.unwrap(),
        baseline_windows,
        "the window stays after the application"
    );
    assert_eq!(device.write(b"late output").await, Err(Kind::BrokenPipe));
    assert_eq!(device.read(&mut [0; 4]).await, Ok(0));
    device.close(virtual_file_system).await.unwrap();
}

/// Only the owner of an entry of a shared directory can remove it, so the node
/// of another user stays, and the terminal takes the next name.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn takes_the_next_name_if_a_node_of_another_user_has_the_first_one() {
    use core::time::Duration;
    use xila::executable::{ExecutableTrait, mount_executables};
    use xila::file_system::Permissions;
    use xila::io_error::Kind;
    use xila::virtual_file_system::ItemStatic;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let task_manager = context.task_manager;
    let virtual_file_system = context.virtual_file_system;
    let parent = task_manager.get_current_task_identifier().await;
    mount_executables!(
        context,
        virtual_file_system,
        parent,
        &[(
            &"/applications/executables/command_line_shell",
            command_line_shell::ShellExecutable
        ),]
    )
    .await
    .unwrap();
    virtual_file_system
        .set_permissions(parent, "/devices", Permissions::SHARED_DIRECTORY)
        .await
        .unwrap();
    let user = context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();

    let (application, identifier) = task_manager
        .spawn(parent, "Terminal", None, async move |task| {
            let path = alloc::format!("/devices/terminal_{task}");
            virtual_file_system
                .mount_static(
                    task,
                    &path.as_str(),
                    ItemStatic::CharacterDevice(&drivers_core::NullDevice),
                )
                .await
                .unwrap();
            task_manager.set_user(task, user).unwrap();
            terminal::TerminalExecutable::main(standard, vec!["true".into()]).await
        })
        .await
        .unwrap();
    let first = alloc::format!("/devices/terminal_{identifier}");
    let next = alloc::format!("{first}_1");
    let owner = async |path: &str| {
        let statistics = virtual_file_system.get_statistics(&path).await;
        statistics.map(|statistics| statistics.user)
    };
    for _ in 0..500 {
        if application.is_finished() || owner(&next).await.is_ok() {
            break;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(owner(&next).await, Ok(user));
    assert!(!application.is_finished());

    task_manager
        .send_signal(identifier, task::signal::Signal::Termination)
        .unwrap();
    assert!(application.join().await.is_ok());
    assert_eq!(owner(&next).await, Err(Kind::NotFound));
    assert_ne!(owner(&first).await, Ok(user));
    assert!(owner(&first).await.is_ok());
}

/// Whether a label at or below `object` contains `text`. The caller holds the
/// graphics lock.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
unsafe fn labels_contain(object: *mut xila::graphics::lvgl::lv_obj_t, text: &str) -> bool {
    use xila::graphics::lvgl;
    unsafe {
        if lvgl::lv_obj_has_class(object, &lvgl::lv_label_class)
            && core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(object))
                .to_string_lossy()
                .contains(text)
        {
            return true;
        }
        (0..lvgl::lv_obj_get_child_count(object))
            .any(|index| labels_contain(lvgl::lv_obj_get_child(object, index as i32), text))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[task::test]
async fn runs_its_arguments_as_a_command_and_keeps_the_output() {
    use alloc::{string::ToString, vec};
    use core::time::Duration;
    use xila::executable::ExecutableTrait;
    use xila::executable::mount_executables;
    use xila::graphics::lvgl;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    mount_executables!(
        context,
        &context.virtual_file_system,
        context.task_manager.get_current_task_identifier().await,
        &[(
            &"/applications/executables/command_line_shell",
            command_line_shell::ShellExecutable
        ),]
    )
    .await
    .unwrap();
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let graphics_manager = xila::graphics::ffi_manager();
    let (application, identifier) = task_manager
        .spawn(parent, "Terminal", None, move |_| {
            terminal::TerminalExecutable::main(
                standard,
                vec!["echo".to_string(), "output of the shortcut".to_string()],
            )
        })
        .await
        .unwrap();

    let mut shown = false;
    for _ in 0..500 {
        shown = graphics_manager
            // SAFETY: the session holds the graphics lock.
            .with_lvgl(|_lvgl| unsafe {
                Ok(labels_contain(
                    lvgl::lv_screen_active(),
                    "output of the shortcut\n",
                ))
            })
            .await
            .unwrap();
        if shown {
            break;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    assert!(shown, "the output of the command is not in the window");
    // The window stays after the command ends.
    assert!(!application.is_finished());

    task_manager
        .send_signal(identifier, task::signal::Signal::Termination)
        .unwrap();
    assert!(application.join().await.is_ok());
}

/// The first button at or below `object` whose label is `text`. The caller
/// holds the graphics lock.
#[cfg(all(
    feature = "terminal-interrupt",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
unsafe fn find_button(
    object: *mut xila::graphics::lvgl::lv_obj_t,
    text: &str,
) -> Option<*mut xila::graphics::lvgl::lv_obj_t> {
    use xila::graphics::lvgl;
    unsafe {
        if lvgl::lv_obj_has_class(object, &lvgl::lv_button_class) && labels_contain(object, text) {
            return Some(object);
        }
        (0..lvgl::lv_obj_get_child_count(object))
            .find_map(|index| find_button(lvgl::lv_obj_get_child(object, index as i32), text))
    }
}

#[cfg(all(
    feature = "terminal-interrupt",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
#[task::test]
async fn stop_button_interrupts_the_selected_task() {
    use alloc::vec;
    use core::time::Duration;
    use xila::executable::ExecutableTrait;
    use xila::executable::mount_executables;
    use xila::file_system::{AccessFlags, character_device::SET_FOREGROUND_TASK};
    use xila::graphics::lvgl;

    let standard = testing::initialize(true, false).await;
    let context = standard.context;
    let task_manager = context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    mount_executables!(
        context,
        &context.virtual_file_system,
        parent,
        &[(
            &"/applications/executables/command_line_shell",
            command_line_shell::ShellExecutable
        ),]
    )
    .await
    .unwrap();
    let graphics_manager = xila::graphics::ffi_manager();
    // The command ends at once, so the shell does not select a task later.
    let (application, identifier) = task_manager
        .spawn(parent, "Terminal", None, move |_| {
            terminal::TerminalExecutable::main(standard, vec!["true".into()])
        })
        .await
        .unwrap();
    task::sleep(Duration::from_millis(500)).await;
    let screen_button = async |text: &str| {
        graphics_manager
            // SAFETY: the session holds the graphics lock.
            .with_lvgl(|_lvgl| unsafe { Ok(find_button(lvgl::lv_screen_active(), text)) })
            .await
            .unwrap()
            .expect("the window has no such button")
    };
    let button = screen_button("Stop").await;
    let completion = screen_button(
        core::ffi::CStr::from_bytes_with_nul(lvgl::LV_SYMBOL_LIST)
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .await;
    let is_disabled = || {
        graphics_manager.with_lvgl(|_lvgl| {
            // SAFETY: the session holds the graphics lock and the window is open.
            Ok(unsafe { lvgl::lv_obj_has_state(button, lvgl::lv_state_t_LV_STATE_DISABLED) })
        })
    };
    // Whether Stop and the completion button are hidden.
    let hidden = || {
        graphics_manager.with_lvgl(|_lvgl| {
            let is_hidden = |button| {
                // SAFETY: the session holds the graphics lock and the window is open.
                unsafe { lvgl::lv_obj_has_flag(button, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN) }
            };
            Ok((is_hidden(button), is_hidden(completion)))
        })
    };
    assert_eq!(hidden().await.unwrap(), (true, false));

    let virtual_file_system = &context.virtual_file_system;
    let path = alloc::format!("/devices/terminal_{identifier}");
    let mut device = virtual_file_system
        .open(&path.as_str(), AccessFlags::READ_WRITE.into(), parent)
        .await
        .unwrap();
    let generation = task_manager.authority(parent).unwrap().generation();
    device
        .control(SET_FOREGROUND_TASK, &generation)
        .await
        .unwrap();
    assert!(!is_disabled().await.unwrap());
    assert_eq!(hidden().await.unwrap(), (false, true));

    graphics_manager
        .with_lvgl(|_lvgl| {
            // SAFETY: the session holds the graphics lock and the window is open.
            unsafe {
                lvgl::lv_obj_send_event(
                    button,
                    lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                    core::ptr::null_mut(),
                )
            };
            Ok(())
        })
        .await
        .unwrap();
    let mut interrupted = false;
    for _ in 0..500 {
        interrupted = task_manager.take_interrupt(parent).unwrap();
        if interrupted {
            break;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
    assert!(interrupted, "Stop did not interrupt the selected task");

    device.control(SET_FOREGROUND_TASK, &0).await.unwrap();
    assert_eq!(hidden().await.unwrap(), (true, false));

    device.close(virtual_file_system).await.unwrap();
    task_manager
        .send_signal(identifier, task::signal::Signal::Termination)
        .unwrap();
    assert!(application.join().await.is_ok());
}
