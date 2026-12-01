use core::{ffi::CStr, time::Duration};
use std::ffi::CString;
use xila::graphics::{FileBrowser, FileBrowserStatus, Manager, get_file_browser_class, lvgl};

pub enum Selection<'a> {
    Confirm(&'a str),
    Reject(&'a str),
    Cancel(&'a str),
}

unsafe fn find(
    root: *mut lvgl::lv_obj_t,
    predicate: &impl Fn(*mut lvgl::lv_obj_t) -> bool,
) -> *mut lvgl::lv_obj_t {
    unsafe {
        if predicate(root) {
            return root;
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find(lvgl::lv_obj_get_child(root, index as i32), predicate);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

/// Edit the browser's path and use the same event as Enter, or click Cancel.
/// Check the result while the graphics lock still excludes the guest.
pub async fn select(manager: &Manager, initial: &str, selection: Selection<'_>) {
    for _ in 0..400 {
        let root = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        {
            let _lock = manager.synchronous_lock();
            unsafe {
                let picker = find(root, &|object| {
                    lvgl::lv_obj_get_class(object) == get_file_browser_class()
                        && !lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
                });
                if !picker.is_null() {
                    let path = find(picker, &|object| {
                        lvgl::lv_obj_has_class(object, &lvgl::lv_textarea_class)
                            && CStr::from_ptr(lvgl::lv_textarea_get_text(object)).to_bytes()
                                == initial.as_bytes()
                    });
                    assert!(!path.is_null(), "Expected the picker to start at {initial}");
                    let input = match selection {
                        Selection::Confirm(input)
                        | Selection::Reject(input)
                        | Selection::Cancel(input) => CString::new(input).unwrap(),
                    };
                    lvgl::lv_textarea_set_text(path, input.as_ptr());
                    let expected = if matches!(selection, Selection::Cancel(_)) {
                        // Select the Cancel control by structure, not by its translated
                        // label: the bottom bar is the last plain container child of the
                        // browser, and Cancel is the first button in it (Core builds the
                        // bar with Cancel before the confirm button, in both layouts).
                        let mut cancel = core::ptr::null_mut();
                        for index in (0..lvgl::lv_obj_get_child_count(picker)).rev() {
                            let child = lvgl::lv_obj_get_child(picker, index as i32);
                            if core::ptr::eq(lvgl::lv_obj_get_class(child), &lvgl::lv_obj_class) {
                                cancel = find(child, &|object| {
                                    lvgl::lv_obj_has_class(object, &lvgl::lv_button_class)
                                });
                                break;
                            }
                        }
                        assert!(!cancel.is_null(), "Missing the picker Cancel button");
                        lvgl::lv_obj_send_event(
                            cancel,
                            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                            core::ptr::null_mut(),
                        );
                        FileBrowserStatus::Cancelled
                    } else {
                        lvgl::lv_obj_send_event(
                            path,
                            lvgl::lv_event_code_t_LV_EVENT_READY,
                            core::ptr::null_mut(),
                        );
                        match selection {
                            Selection::Confirm(_) => FileBrowserStatus::Selected,
                            _ => FileBrowserStatus::Pending,
                        }
                    };
                    // SAFETY: the class check identifies a live FileBrowser, and
                    // the lock protects access until the end of this block.
                    assert_eq!((*picker.cast::<FileBrowser>()).status(), expected);
                    return;
                }
            }
        }
        xila::task::sleep(Duration::from_millis(5)).await;
    }
    panic!("The application did not open the system file browser");
}
