#![cfg(all(
    feature = "file-actions",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

use core::{ffi::CStr, ptr::null_mut};
use embassy_futures::select::{Either, select};
use xila::{
    file_system::Path,
    graphics::{self, lvgl::*},
    io_error::Kind,
    task,
    virtual_file_system::{File, VirtualFileSystem},
};

testing_support::instantiate_global_allocator!();

// The children of the browser root: the toolbar, the message, the list and the bar.
const TOOLBAR: i32 = 0;
const LIST: i32 = 2;
const BAR: i32 = 3;

// The rows of `/test`. The top spacer is the first child of the list.
const FOLDER: i32 = 1;
const ITEM: i32 = 2;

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

    async fn send(&self, parent: i32, child: i32, code: lv_event_code_t) {
        self.access(|root| {
            // SAFETY: the graphics lock protects the browser and its children.
            unsafe {
                let object = lv_obj_get_child(lv_obj_get_child(root, parent), child);
                lv_obj_send_event(object, code, null_mut());
            }
        })
        .await;
    }

    async fn long_press(&self, row: i32) {
        self.send(LIST, row, lv_event_code_t_LV_EVENT_LONG_PRESSED)
            .await;
        self.send(LIST, row, lv_event_code_t_LV_EVENT_CLICKED).await;
    }

    /// Wait for a dialog, then click its button `index`.
    async fn dialog(&self, index: i32) {
        self.wait_dialog(Some(index)).await;
    }

    /// Wait for a dialog, then click its button `click`, if any.
    async fn wait_dialog(&self, click: Option<i32>) {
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
                        if let Some(index) = click {
                            let message = lv_obj_get_child(backdrop, 0);
                            let button = lv_obj_get_child(lv_msgbox_get_footer(message), index);
                            lv_obj_send_event(button, lv_event_code_t_LV_EVENT_CLICKED, null_mut());
                        }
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

    /// Wait until a dialog shows the message `text`.
    async fn message(&self, text: &CStr) {
        for _ in 0..100 {
            self.wait_dialog(None).await;
            let shown = self
                .access(|root| {
                    // SAFETY: the graphics lock protects the window and the dialog.
                    unsafe {
                        let backdrop = lv_obj_get_child(lv_obj_get_parent(root), -1);
                        if backdrop == root {
                            return false;
                        }
                        let content = lv_msgbox_get_content(lv_obj_get_child(backdrop, 0));
                        let label = lv_obj_get_child(content, 0);
                        CStr::from_ptr(lv_label_get_text(label)) == text
                    }
                })
                .await;
            if shown {
                return;
            }
            sleep().await;
        }
        panic!("expected the message {text:?}");
    }

    /// Wait until the bar of the browser shows, for a name or a destination.
    async fn bar(&self) {
        for _ in 0..100 {
            if self.bar_visible().await {
                return;
            }
            sleep().await;
        }
        panic!("expected a visible bar");
    }

    async fn bar_visible(&self) -> bool {
        self.access(|root| {
            // SAFETY: the graphics lock protects the browser and its bar.
            unsafe {
                let bar = lv_obj_get_child(root, BAR);
                !lv_obj_has_flag(root, lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
                    && !lv_obj_has_flag(bar, lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
            }
        })
        .await
    }

    async fn type_name(&self, name: &CStr) {
        self.access(|root| {
            // SAFETY: the graphics lock protects the toolbar and its text field.
            unsafe {
                let toolbar = lv_obj_get_child(root, TOOLBAR);
                let field = (0..lv_obj_get_child_count(toolbar))
                    .map(|index| lv_obj_get_child(toolbar, index as i32))
                    .find(|child| lv_obj_check_type(*child, &raw const lv_textarea_class))
                    .unwrap();
                lv_textarea_set_text(field, name.as_ptr());
            }
        })
        .await;
    }
}

async fn sleep() {
    task::Manager::sleep(core::time::Duration::from_millis(5)).await;
}

/// Wait until `path` exists or not, as `exists` says.
async fn wait_for(vfs: &VirtualFileSystem, task: task::TaskIdentifier, path: &str, exists: bool) {
    for _ in 0..100 {
        let result = vfs
            .get_link_statistics_for_task(task, &Path::from_str(path))
            .await;
        if result.is_ok() == exists && (exists || result == Err(Kind::NotFound)) {
            return;
        }
        sleep().await;
    }
    panic!("unexpected state of {path}");
}

#[task::test]
async fn long_press_renames_transfers_and_deletes() {
    let context = testing::initialize(true, false).await.context;
    let graphics = context.graphics_manager.unwrap();
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    vfs.create_directory(task, &"/test").await.unwrap();
    vfs.create_directory(task, &"/test/folder").await.unwrap();
    File::write_to_path(vfs, task, "/test/item", b"sample")
        .await
        .unwrap();
    let mut manager = file_manager::FileManager::new(context, "/test")
        .await
        .unwrap();
    let screen = Screen {
        graphics,
        root: manager.browser().as_ptr().cast(),
    };

    let user = async {
        // Rename, with the confirm button of the name field.
        screen.long_press(ITEM).await;
        screen.dialog(0).await;
        screen.bar().await;
        screen.type_name(c"note").await;
        screen.send(BAR, 1, lv_event_code_t_LV_EVENT_CLICKED).await;
        wait_for(vfs, task, "/test/note", true).await;
        wait_for(vfs, task, "/test/item", false).await;

        // Copy into the folder through the directory picker.
        screen.long_press(ITEM).await;
        screen.dialog(2).await;
        screen.dialog(1).await;
        screen.bar().await;
        screen
            .send(LIST, FOLDER, lv_event_code_t_LV_EVENT_CLICKED)
            .await;
        screen.send(BAR, 1, lv_event_code_t_LV_EVENT_CLICKED).await;
        wait_for(vfs, task, "/test/folder/note", true).await;
        wait_for(vfs, task, "/test/note", true).await;

        // A move onto the existing copy reports an error and keeps the source.
        screen.long_press(ITEM).await;
        screen.dialog(2).await;
        screen.dialog(2).await;
        screen.bar().await;
        screen
            .send(LIST, FOLDER, lv_event_code_t_LV_EVENT_CLICKED)
            .await;
        screen.send(BAR, 1, lv_event_code_t_LV_EVENT_CLICKED).await;
        screen.dialog(0).await;
        wait_for(vfs, task, "/test/note", true).await;

        // A rename onto an existing entry reports an error and keeps the source.
        screen.long_press(ITEM).await;
        screen.dialog(0).await;
        screen.bar().await;
        screen.type_name(c"folder").await;
        screen.send(BAR, 1, lv_event_code_t_LV_EVENT_CLICKED).await;
        screen.dialog(0).await;
        wait_for(vfs, task, "/test/note", true).await;

        // The browser drops a long press that arrives before the name field opens. The
        // field stays open until the user cancels it.
        screen.long_press(ITEM).await;
        screen.wait_dialog(None).await;
        screen.long_press(FOLDER).await;
        screen.dialog(0).await;
        screen.bar().await;
        for _ in 0..20 {
            sleep().await;
        }
        assert!(screen.bar_visible().await);
        screen.send(BAR, 0, lv_event_code_t_LV_EVENT_CLICKED).await;
        assert!(!screen.bar_visible().await);
        wait_for(vfs, task, "/test/note", true).await;

        // A cancelled deletion keeps the file. A confirmed one removes it.
        screen.long_press(ITEM).await;
        screen.dialog(1).await;
        screen.dialog(0).await;
        screen.long_press(ITEM).await;
        screen.dialog(1).await;
        wait_for(vfs, task, "/test/note", true).await;
        screen.dialog(1).await;
        wait_for(vfs, task, "/test/note", false).await;

        // A folder goes with its content, and a dialog shows the number of items.
        screen.long_press(FOLDER).await;
        screen.dialog(1).await;
        screen.dialog(1).await;
        wait_for(vfs, task, "/test/folder", false).await;
        screen.message(c"Deleted items: 2").await;
        screen.dialog(0).await;
    };
    let events = async { while manager.handle_events().await {} };
    assert!(matches!(select(events, user).await, Either::Second(())));
}
