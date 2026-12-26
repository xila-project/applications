#![cfg(all(
    feature = "open-file",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

extern crate alloc;

use alloc::{boxed::Box, string::String, vec::Vec};
use core::ptr::null_mut;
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

    /// Wait for a dialog, then click its button `index`.
    async fn dialog(&self, index: i32) {
        for _ in 0..100 {
            let found = self
                .access(|root| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    unsafe {
                        let backdrop = lv_obj_get_child(lv_obj_get_parent(root), -1);
                        if backdrop == root
                            || lv_obj_has_flag(backdrop, lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
                        {
                            return false;
                        }
                        let message = lv_obj_get_child(backdrop, 0);
                        let button = lv_obj_get_child(lv_msgbox_get_footer(message), index);
                        lv_obj_send_event(button, lv_event_code_t_LV_EVENT_CLICKED, null_mut());
                        true
                    }
                })
                .await;
            if found {
                return;
            }
            sleep().await;
        }
        panic!("expected a visible dialog");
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

    let package = "/applications/bundles/org.example.viewer";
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
            &"/applications/bundles/org.example.viewer/executables/viewer",
            Recorder
        )]
    )
    .await
    .unwrap();
    let package_shortcut = "/applications/bundles/org.example.viewer/shortcuts/main.json";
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
        screen.dialog(0).await;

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
        screen.dialog(2).await;
        assert_eq!(started(2).await, ["b", "/test/notes.txt"]);

        // The only application of a type is a package of another origin: the
        // first use asks, the next one does not.
        File::write_to_path(vfs, task, package_shortcut, viewer.as_bytes())
            .await
            .unwrap();
        screen.tap(OTHER).await;
        screen.dialog(1).await;
        assert_eq!(started(3).await, ["/test/other.bin"]);
        screen.tap(OTHER).await;
        assert_eq!(started(4).await, ["/test/other.bin"]);
    };
    let application = async { while manager.handle_events().await {} };
    let limit = task::Manager::sleep(core::time::Duration::from_secs(10));
    assert!(matches!(
        select(user, select(application, limit)).await,
        Either::First(())
    ));
}
