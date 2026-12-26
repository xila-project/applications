#![cfg(all(
    feature = "open-file",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{ffi::CStr, ptr::null_mut};
use embassy_futures::select::{Either, select};
use std::sync::Mutex;
use xila::{
    executable::{self, ExecutableTrait, Standard, mount_executables},
    graphics::{self, lvgl::*},
    task,
    virtual_file_system::{File, hierarchy::ignore_already_exists_error},
};

testing_support::instantiate_global_allocator!();

// The list of the browser root, and its rows. The top spacer is the first child.
const LIST: i32 = 2;
const NOTES: i32 = 1;
const OTHER: i32 = 2;

/// The content of the message box of the visible dialog, if one is visible.
///
/// # Safety
/// The caller must hold the graphics lock. `root` must be live.
unsafe fn message_box(root: *mut lv_obj_t) -> Option<*mut lv_obj_t> {
    // SAFETY: the dialog is the last child of the window, which holds the browser.
    unsafe {
        let backdrop = lv_obj_get_child(lv_obj_get_parent(root), -1);
        (backdrop != root && !lv_obj_has_flag(backdrop, lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN))
            .then(|| lv_obj_get_child(backdrop, 0))
    }
}

/// # Safety
/// The caller must hold the graphics lock. `label` must be a live label.
unsafe fn text(label: *mut lv_obj_t) -> String {
    // SAFETY: see the function documentation.
    unsafe { CStr::from_ptr(lv_label_get_text(label)) }
        .to_string_lossy()
        .into_owned()
}

/// The arguments of each start of [`Recorder`].
static STARTS: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

struct Recorder;

impl ExecutableTrait for Recorder {
    fn main(_standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(async move {
            STARTS.lock().unwrap().push(arguments);
            Ok(())
        })
    }
}

struct Screen {
    graphics: &'static graphics::Manager,
    root: *mut lv_obj_t,
}

impl Screen {
    async fn access<R>(&self, access: impl FnOnce(*mut lv_obj_t) -> R) -> R {
        self.graphics
            .with_lvgl(|_| Ok(access(self.root)))
            .await
            .unwrap()
    }

    async fn tap(&self, row: i32) {
        self.access(|root| {
            // SAFETY: the graphics lock protects the browser and its children.
            unsafe {
                let object = lv_obj_get_child(lv_obj_get_child(root, LIST), row);
                lv_obj_send_event(object, lv_event_code_t_LV_EVENT_SHORT_CLICKED, null_mut());
            }
        })
        .await;
    }

    /// Wait for a dialog whose button `index` shows `label`, then click the
    /// button. Gives the message of the dialog.
    async fn answer(&self, index: i32, label: &str) -> String {
        for _ in 0..100 {
            let found = self
                .access(|root| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    unsafe {
                        let message = message_box(root)?;
                        let footer = lv_msgbox_get_footer(message);
                        let button = lv_obj_get_child(footer, index);
                        if button.is_null() || text(lv_obj_get_child(button, 0)) != label {
                            return None;
                        }
                        let content = text(lv_obj_get_child(lv_msgbox_get_content(message), 0));
                        lv_obj_send_event(button, lv_event_code_t_LV_EVENT_CLICKED, null_mut());
                        Some(content)
                    }
                })
                .await;
            if let Some(content) = found {
                return content;
            }
            sleep().await;
        }
        panic!("expected a dialog with the button {label}");
    }

    /// Wait until a dialog is visible, or until the File Manager deleted it. A
    /// click only hides a dialog. The File Manager deletes it when it continues,
    /// so a tap after that point is not part of the open that showed the dialog.
    async fn dialog_is(&self, open: bool) {
        for _ in 0..100 {
            let found = self
                .access(|root| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    unsafe {
                        if open {
                            message_box(root).is_some()
                        } else {
                            // The browser is the last child of its window again.
                            lv_obj_get_child(lv_obj_get_parent(root), -1) != root
                        }
                    }
                })
                .await;
            if found == open {
                return;
            }
            sleep().await;
        }
        panic!("expected a dialog: {open}");
    }
}

async fn sleep() {
    task::Manager::sleep(core::time::Duration::from_millis(5)).await;
}

/// Wait for `count` starts, and give the arguments of the last one.
async fn started(count: usize) -> Vec<String> {
    for _ in 0..200 {
        {
            let starts = STARTS.lock().unwrap();
            if starts.len() == count {
                return starts[count - 1].clone();
            }
        }
        sleep().await;
    }
    panic!("expected {count} starts");
}

#[task::test]
async fn a_tap_opens_a_file_with_an_application_of_its_type() {
    let context = testing::initialize(true, false).await.context;
    let graphics = context.graphics_manager.unwrap();
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    mount_executables!(
        context,
        vfs,
        task,
        &[(&"/applications/executables/recorder", Recorder)]
    )
    .await
    .unwrap();
    for directory in [
        "/test",
        "/configuration/shared",
        "/configuration/shared/applications",
        "/configuration/shared/applications/shortcuts",
    ] {
        ignore_already_exists_error(vfs.create_directory(task, &directory).await).unwrap();
    }
    for file in ["/test/notes.txt", "/test/other.bin"] {
        File::write_to_path(vfs, task, file, b"sample")
            .await
            .unwrap();
    }
    let shortcut = |name: &str, argument: &str| {
        alloc::format!(
            r#"{{"name":"{name}","command":"/applications/executables/recorder","arguments":["{argument}"],"terminal":false,"icon_string":"","icon_color":[0,0,0],"file_extensions":["txt"]}}"#
        )
    };
    let path =
        |name: &str| alloc::format!("/configuration/shared/applications/shortcuts/{name}.json");
    File::write_to_path(
        vfs,
        task,
        path("alpha").as_str(),
        shortcut("Alpha", "a").as_bytes(),
    )
    .await
    .unwrap();

    let package = "/applications/bundles/dev.xila.viewer";
    ignore_already_exists_error(vfs.create_directory(task, &"/applications/bundles").await)
        .unwrap();
    for directory in ["", "/shortcuts", "/executables"] {
        let directory = alloc::format!("{package}{directory}");
        ignore_already_exists_error(vfs.create_directory(task, &directory.as_str()).await).unwrap();
    }
    mount_executables!(
        context,
        vfs,
        task,
        &[(
            &"/applications/bundles/dev.xila.viewer/executables/viewer",
            Recorder
        )]
    )
    .await
    .unwrap();
    let package_shortcut = "/applications/bundles/dev.xila.viewer/shortcuts/main.json";
    let viewer = r#"{"name":"Viewer","command":"@bundle/executables/viewer","arguments":[],"terminal":false,"icon_string":"","icon_color":[0,0,0],"file_extensions":["bin"]}"#;

    let mut manager = file_manager::FileManager::new(context, "/test")
        .await
        .unwrap();
    let screen = Screen {
        graphics,
        root: manager.browser().as_ptr().cast(),
    };

    let user = async {
        // One application of the type starts at once.
        screen.tap(NOTES).await;
        assert_eq!(started(1).await, ["a", "/test/notes.txt"]);

        // No application: a message, and no start.
        screen.tap(OTHER).await;
        screen.answer(0, "OK").await;
        screen.dialog_is(false).await;

        // Two applications: the user chooses the second one.
        File::write_to_path(
            vfs,
            task,
            path("beta").as_str(),
            shortcut("Beta", "b").as_bytes(),
        )
        .await
        .unwrap();
        screen.tap(NOTES).await;
        screen.answer(2, "Beta").await;
        assert_eq!(started(2).await, ["b", "/test/notes.txt"]);

        // The only application of a type is a package. It asks at its first
        // use, also with the prefix of Xila.
        File::write_to_path(vfs, task, package_shortcut, viewer.as_bytes())
            .await
            .unwrap();
        screen.tap(OTHER).await;
        screen.dialog_is(true).await;
        // The second tap of a double tap. It asks nothing after Cancel.
        screen.tap(OTHER).await;
        screen.answer(0, "Cancel").await;
        screen.dialog_is(false).await;
        for _ in 0..10 {
            sleep().await;
        }
        screen.dialog_is(false).await;
        assert_eq!(STARTS.lock().unwrap().len(), 2);
        // Cancel records no choice, so the next tap asks again.
        screen.tap(OTHER).await;
        screen.answer(1, "Viewer").await;
        assert_eq!(started(3).await, ["/test/other.bin"]);
        screen.tap(OTHER).await;
        assert_eq!(started(4).await, ["/test/other.bin"]);

        // Three applications take two dialogs. The name of the third one has a
        // NUL and a line end, and is too long.
        let hostile = viewer
            .replace(
                "Viewer",
                r"Text\u0000\nViewer with a very long name that does not stop",
            )
            .replace(r#"["bin"]"#, r#"["txt"]"#);
        File::write_to_path(
            vfs,
            task,
            alloc::format!("{package}/shortcuts/text.json").as_str(),
            hostile.as_bytes(),
        )
        .await
        .unwrap();
        screen.tap(NOTES).await;
        screen.answer(2, "More").await;
        let shown = "Text  Viewer with a very long na";
        let message = screen.answer(2, shown).await;
        assert_eq!(
            message.lines().skip(1).collect::<Vec<_>>(),
            ["Beta", &alloc::format!("dev.xila.viewer: {shown}")]
        );
        assert_eq!(started(5).await, ["/test/notes.txt"]);
    };
    let application = async { while manager.handle_events().await {} };
    let limit = task::Manager::sleep(core::time::Duration::from_secs(10));
    assert!(matches!(
        select(user, select(application, limit)).await,
        Either::First(())
    ));
}
