#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
#[path = "support/applications.rs"]
mod applications;
testing_support::instantiate_global_allocator!();
#[path = "support/file_browser.rs"]
mod file_browser;
#[path = "support/localization.rs"]
mod localization;
#[path = "support/graphics.rs"]
mod support;

use core::time::Duration;
use file_browser::{Selection, select};
use xila::task;
use xila::{
    file_system::{AccessFlags, CreateFlags, Flags},
    graphics::{Manager, Window, lvgl},
    io_error::Kind,
    virtual_file_system::{File, SynchronousDirectory, VirtualFileSystem},
};

unsafe fn find(
    root: *mut lvgl::lv_obj_t,
    class: *const lvgl::lv_obj_class_t,
    expected: &str,
    exact: bool,
) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_get_class(root) == class {
            let label = core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(root)).to_string_lossy();
            let matches = if exact {
                label == expected
            } else {
                label.contains(expected)
            };
            if matches {
                return root;
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find(
                lvgl::lv_obj_get_child(root, index as i32),
                class,
                expected,
                exact,
            );
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

async fn wait_label(manager: &Manager, expected: &str) {
    for _ in 0..400 {
        let shown = manager
            .with_lvgl(|access| {
                if manager.get_window_count(access)? == 0 {
                    return Ok(false);
                }
                let root = manager.get_window_identifier(access, 0)? as *mut lvgl::lv_obj_t;
                // SAFETY: this session holds the graphics lock from the lookup
                // to the last use of the window.
                Ok(unsafe { !find(root, &lvgl::lv_label_class, expected, false).is_null() })
            })
            .await
            .unwrap();
        if shown {
            return;
        }
        xila::task::sleep(Duration::from_millis(5)).await;
    }
    panic!("Text Editor did not show {expected:?}");
}

async fn action(manager: &Manager, key: &str) {
    manager
        .with_lvgl(|access| {
            let root = manager.get_window_identifier(access, 0)? as *mut lvgl::lv_obj_t;
            unsafe {
                // SAFETY: this session holds the graphics lock and the
                // identifier points to the live window, so the raw pointer and
                // pop share one session.
                let window = Window::from_raw(root).unwrap();
                // SAFETY: the same lock and live window protect the queue.
                while Window::pop_event(window).is_some() {}
                let label = find(
                    root,
                    &lvgl::lv_label_class,
                    &localization::text("text_editor", key),
                    true,
                );
                assert!(!label.is_null(), "Missing action {key}");
                let button = lvgl::lv_obj_get_parent(label);
                assert_eq!(
                    lvgl::lv_obj_get_class(button),
                    &lvgl::lv_button_class as *const _
                );
                lvgl::lv_obj_send_event(
                    button,
                    lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                    core::ptr::null_mut(),
                );
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn fill_disk(filesystem: &VirtualFileSystem, task: task::TaskIdentifier, path: &str) {
    let mut filler = File::open(
        filesystem,
        task,
        path,
        Flags::new(
            AccessFlags::Write,
            Some(CreateFlags::CREATE_EXCLUSIVE),
            None,
        ),
    )
    .await
    .unwrap();
    let block = [0; 512];
    // Commit each block so the failed write leaves the earlier blocks allocated.
    let mut failure = None;
    for _ in 0..1024 {
        let result = async {
            assert_eq!(filler.write(&block).await?, block.len());
            filler.flush().await
        }
        .await;
        if let Err(error) = result {
            failure = Some(error);
            break;
        }
    }
    assert_eq!(failure, Some(Kind::NoSpace));
    // The volume did not get the last block.
    assert_eq!(filler.close(filesystem).await, Err(Kind::InputOutput));
}

/// Start Text Editor with `path` as its argument.
async fn start(
    context: &'static xila::executable::ExecutableContext,
    task: task::TaskIdentifier,
    path: &str,
) -> task::JoinHandle<isize> {
    let null = "/devices/standard_io/null";
    let standard = xila::executable::Standard::open(
        &null,
        &null,
        &null,
        task,
        context.virtual_file_system,
        context,
    )
    .await
    .unwrap();
    xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/text_editor".into(),
            "--".into(),
            path.into(),
        ],
        standard,
        None,
    )
    .await
    .unwrap()
}

async fn close_window(manager: &Manager) {
    manager
        .with_lvgl(|lvgl| {
            let window = manager.get_window_identifier(lvgl, 0)?;
            manager.send_window_close_request(lvgl, window)
        })
        .await
        .unwrap();
}

/// Close the window of Text Editor and wait for its end.
async fn close(manager: &Manager, handle: task::JoinHandle<isize>) {
    close_window(manager).await;
    assert_eq!(handle.join().await, 0);
}

#[task::test]
async fn guest_opens_pages_edits_and_saves_large_file() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    vfs.ensure_user_application_directories(task, xila::users::UserIdentifier::ROOT, "text_editor")
        .await
        .unwrap();
    let path = "/users/root/applications/text_editor/data/document.txt";
    let original = "a".repeat(9000);
    let mut source = File::open(
        vfs,
        task,
        path,
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    let mut remaining = original.as_bytes();
    while !remaining.is_empty() {
        let written = source.write(remaining).await.unwrap();
        assert_ne!(written, 0);
        remaining = &remaining[written..];
    }
    source.close(vfs).await.unwrap();
    let mut source_contents = Vec::new();
    File::read_from_path(vfs, task, path, &mut source_contents)
        .await
        .unwrap();
    assert_eq!(source_contents, original.as_bytes());
    let binary = applications::build("xila-text-editor").unwrap();
    testing::load_file(vfs, binary, "/applications/executables/text_editor")
        .await
        .unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();
    let handle = xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/text_editor".into(),
        ],
        standard,
        None,
    )
    .await
    .unwrap();
    wait_label(
        manager,
        &localization::text("text_editor", "file_path.picker_instructions"),
    )
    .await;
    let directory = "/users/root/applications/text_editor/data";
    let initial = "/users/root/applications/text_editor/data/untitled.txt";
    action(manager, "controls.open_file").await;
    select(manager, initial, Selection::Reject("/missing.txt")).await;
    select(manager, "/missing.txt", Selection::Confirm(path)).await;
    wait_label(manager, &localization::text("text_editor", "status.opened")).await;
    wait_label(manager, "4096 / 9000").await;
    xila::task::sleep(Duration::from_millis(30)).await;
    action(manager, "navigation.next_page").await;
    wait_label(manager, "8192 / 9000").await;
    xila::task::sleep(Duration::from_millis(30)).await;
    manager
        .with_lvgl(|access| {
            let root = manager.get_window_identifier(access, 0)? as *mut lvgl::lv_obj_t;
            unsafe {
                // The read-only path label is in details. The document is the
                // only textarea that is a direct child of the window.
                let mut text = core::ptr::null_mut();
                for index in 0..lvgl::lv_obj_get_child_count(root) {
                    let child = lvgl::lv_obj_get_child(root, index as i32);
                    if lvgl::lv_obj_get_class(child) == &lvgl::lv_textarea_class {
                        text = child;
                    }
                }
                assert!(!text.is_null());
                lvgl::lv_textarea_set_text(text, c"edited".as_ptr());
            }
            Ok(())
        })
        .await
        .unwrap();
    action(manager, "controls.new_file").await;
    wait_label(
        manager,
        &localization::text("text_editor", "warnings.unsaved_new_or_open_again"),
    )
    .await;
    let edited = format!("{}edited{}", "a".repeat(4096), "a".repeat(9000 - 8192));
    // The New action committed the page before asking about unsaved changes.
    let filler = "/temporary/text-editor-disk-filler";
    fill_disk(vfs, task, filler).await;
    action(manager, "controls.save_file").await;
    wait_label(
        manager,
        &localization::text("text_editor", "errors.save_failed_working_copy_preserved"),
    )
    .await;
    File::read_from_path(vfs, task, path, &mut source_contents)
        .await
        .unwrap();
    assert_eq!(source_contents, original.as_bytes());

    vfs.remove(task, filler).await.unwrap();
    action(manager, "controls.save_file").await;
    wait_label(manager, &localization::text("text_editor", "status.saved")).await;
    File::read_from_path(vfs, task, path, &mut source_contents)
        .await
        .unwrap();
    assert_eq!(source_contents, edited.as_bytes());

    let destination = "/users/root/applications/text_editor/data/edited.txt";
    action(manager, "controls.save_as").await;
    select(manager, path, Selection::Cancel(destination)).await;
    xila::task::sleep(Duration::from_millis(30)).await;
    action(manager, "controls.save_as").await;
    select(manager, path, Selection::Confirm(destination)).await;
    wait_label(manager, &localization::text("text_editor", "status.saved")).await;
    xila::task::sleep(Duration::from_millis(30)).await;
    let mut saved = Vec::new();
    File::read_from_path(vfs, task, destination, &mut saved)
        .await
        .unwrap();
    assert_eq!(saved, edited.as_bytes());
    action(manager, "controls.choose_folder").await;
    select(manager, directory, Selection::Confirm(directory)).await;
    wait_label(
        manager,
        &localization::text("text_editor", "status.folder_selected"),
    )
    .await;
    manager
        .with_lvgl(|lvgl| {
            let window = manager.get_window_identifier(lvgl, 0)?;
            manager.send_window_close_request(lvgl, window)
        })
        .await
        .unwrap();
    let exit = handle.join().await;
    assert_eq!(exit, 0);
    let directory =
        SynchronousDirectory::open(vfs, task, "/users/root/applications/text_editor/data").unwrap();
    let names: Vec<_> = directory.map(|entry| entry.name).collect();
    assert!(names.iter().any(|name| name == "document.txt"));
    assert!(
        !names
            .iter()
            .any(|name| name.starts_with(".xila-text-editor-"))
    );

    // A path argument, as the File Manager gives it, opens at the start.
    let handle = start(context, task, destination).await;
    wait_label(manager, &localization::text("text_editor", "status.opened")).await;
    close(manager, handle).await;

    // New and Save do not replace a file that did not open. A path without a
    // file is the one that Save writes.
    let binary = "/users/root/applications/text_editor/data/binary.txt";
    let missing = "/users/root/applications/text_editor/data/missing.txt";
    File::write_to_path(vfs, task, binary, b"\xff\0binary")
        .await
        .unwrap();
    for (argument, status, saved) in [
        (binary, "errors.not_text", initial),
        (missing, "file_path.picker_instructions", missing),
    ] {
        let handle = start(context, task, argument).await;
        wait_label(manager, &localization::text("text_editor", status)).await;
        action(manager, "controls.new_file").await;
        wait_label(
            manager,
            &localization::text("text_editor", "file_path.new_file_default_name"),
        )
        .await;
        xila::task::sleep(Duration::from_millis(30)).await;
        action(manager, "controls.save_file").await;
        wait_label(manager, &localization::text("text_editor", "status.saved")).await;
        File::read_from_path(vfs, task, saved, &mut source_contents)
            .await
            .unwrap();
        assert_eq!(source_contents, b"");
        close(manager, handle).await;
    }
    File::read_from_path(vfs, task, binary, &mut source_contents)
        .await
        .unwrap();
    assert_eq!(source_contents, b"\xff\0binary");

    // Save does not replace a file that the document did not come from. It
    // opens Save as: for the default file that did not open, an older default
    // file, a file that another program created, and `new.txt` after Folder.
    let later = "/users/root/applications/text_editor/data/later.txt";
    let new = "/users/root/applications/text_editor/data/new.txt";
    let data = "/users/root/applications/text_editor/data";
    File::write_to_path(vfs, task, initial, b"\xff")
        .await
        .unwrap();
    for (argument, status, target, content) in [
        (initial, "errors.not_text", initial, &b"\xff"[..]),
        (binary, "errors.not_text", initial, b"older"),
        (later, "file_path.picker_instructions", later, b"other"),
        (missing, "status.opened", new, b"kept"),
    ] {
        let handle = start(context, task, argument).await;
        wait_label(manager, &localization::text("text_editor", status)).await;
        File::write_to_path(vfs, task, target, content)
            .await
            .unwrap();
        if target == new {
            action(manager, "controls.choose_folder").await;
            select(manager, data, Selection::Confirm(data)).await;
            wait_label(
                manager,
                &localization::text("text_editor", "status.folder_selected"),
            )
            .await;
            xila::task::sleep(Duration::from_millis(30)).await;
        }
        action(manager, "controls.new_file").await;
        wait_label(
            manager,
            &localization::text("text_editor", "file_path.new_file_default_name"),
        )
        .await;
        xila::task::sleep(Duration::from_millis(30)).await;
        action(manager, "controls.save_file").await;
        select(manager, target, Selection::Cancel(destination)).await;
        xila::task::sleep(Duration::from_millis(30)).await;
        File::read_from_path(vfs, task, target, &mut source_contents)
            .await
            .unwrap();
        assert_eq!(source_contents, content);
        // The new document is not saved, so the first request only warns.
        close_window(manager).await;
        wait_label(
            manager,
            &localization::text("text_editor", "warnings.unsaved_close_again"),
        )
        .await;
        close(manager, handle).await;
    }
}
