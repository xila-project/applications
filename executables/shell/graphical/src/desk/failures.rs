use alloc::{
    collections::VecDeque,
    ffi::CString,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    graphics::{
        self, lvgl,
        modal_dialog::{DefaultButton, Dialog, DialogOptions, DialogStatus},
    },
    internationalization::t,
    log::warning,
    task::JoinHandle,
    virtual_file_system::File,
};

use super::capture;

pub(super) struct Application {
    pub name: String,
    pub handle: JoinHandle<isize>,
    pub error: Option<File<'static>>,
}

#[derive(Default)]
pub(super) struct Failures {
    pub running: Vec<Application>,
    messages: VecDeque<(String, String)>,
    dialog: Option<Dialog>,
}

fn label(mut text: String) -> CString {
    text.retain(|character| character != '\0');
    CString::new(text).unwrap()
}

impl Failures {
    pub fn report(&mut self, name: String, message: String) {
        self.messages.push_back((name, message));
    }

    pub async fn collect(&mut self) {
        let mut index = 0;
        while index < self.running.len() {
            if !self.running[index].handle.is_finished() {
                index += 1;
                continue;
            }

            // Only this desk owns the result. The join cannot wait for a live task.
            let application = self.running.swap_remove(index);
            let status = application.handle.join().await;
            if status != 0 {
                // The command line shell shows the same code as a positive number.
                let line = t!("errors.exit_status", status = status.unsigned_abs()).to_string();
                // The spare bytes hold the line break, the status line and the
                // end of the C string, so that the dialog takes this buffer.
                let mut message = application
                    .error
                    .map(|file| capture::read_tail(file, line.len() + 2))
                    .unwrap_or_default();
                // A final newline would add a blank line to the dialog.
                message.truncate(message.trim_end_matches(['\n', '\r']).len());
                if !message.is_empty() {
                    message.push('\n');
                }
                message.push_str(&line);
                self.report(application.name, message);
            }
        }
        if self.running.is_empty() {
            self.running = Vec::new();
        }
    }

    pub fn update(&mut self, guard: &mut graphics::GraphicsGuard<'_>) {
        if self.dialog.is_none() && self.messages.is_empty() {
            return;
        }
        let result = guard.with_lvgl(|session| {
            if let Some(dialog) = &self.dialog {
                if dialog.get_status(session) == DialogStatus::Pending {
                    return Ok(());
                }
                self.dialog.take().unwrap().delete(session);
            }
            if let Some((name, message)) = self.messages.pop_front() {
                if self.messages.is_empty() {
                    self.messages = VecDeque::new();
                }
                let screen = graphics::ffi_manager().get_current_screen(session)?;
                // SAFETY: the session protects the active screen. The dialog copies the text.
                self.dialog = Some(unsafe {
                    Dialog::create(
                        session,
                        screen,
                        DialogOptions {
                            title: &label(name),
                            message: &label(message),
                            buttons: &[DefaultButton::Ok.label()],
                            destructive: false,
                        },
                    )?
                });
                // Open the dialog at its end: the newest output and the exit
                // status are there, and keypad users cannot scroll.
                // SAFETY: the session protects the screen. The new dialog is its
                // last child, and its first child is the message box.
                unsafe {
                    let message_box = lvgl::lv_obj_get_child(lvgl::lv_obj_get_child(screen, -1), 0);
                    let content = lvgl::lv_msgbox_get_content(message_box);
                    lvgl::lv_obj_scroll_to_y(content, i32::MAX, false);
                }
            }
            Ok(())
        });
        if let Err(error) = result.flatten() {
            warning!("Failed to show application error: {error:?}");
        }
    }

    pub fn close(&mut self, guard: &mut graphics::GraphicsGuard<'_>) {
        if let Some(dialog) = self.dialog.take() {
            let _ = guard.with_lvgl(|session| dialog.delete(session));
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use alloc::format;
    use core::time::Duration;

    const PANIC: &str = "thread 'main' panicked at src/main.rs:12:5:\n\
        index out of bounds: the len is 3 but the index is 7\n\
        note: run with `RUST_BACKTRACE=1` environment variable\n\
        to display a backtrace\n";

    #[task::test]
    async fn the_dialog_shows_the_end_of_the_error_output() {
        let standard = testing::initialize(true, false).await;
        let context = standard.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let manager = graphics::ffi_manager();
        let mut failures = Failures::default();

        for (width, height) in [(320, 240), (480, 320)] {
            for (output, last_line) in [
                ("one\ntwo\nthree\nlast\n", "last"),
                (PANIC, "to display a backtrace"),
            ] {
                let (mut writer, reader) = capture::open(context.virtual_file_system, task)
                    .await
                    .unwrap();
                writer.write(output.as_bytes()).await.unwrap();
                let (handle, _) = context
                    .task_manager
                    .spawn(task, "failing", None, |_| async { 101_isize })
                    .await
                    .unwrap();
                failures.running.push(Application {
                    name: "Meter".into(),
                    handle,
                    error: Some(reader),
                });
                while !failures.running.is_empty() {
                    task::sleep(Duration::from_millis(5)).await;
                    failures.collect().await;
                }

                let mut guard = manager.lock().await;
                guard
                    .with_lvgl(|_| {
                        // SAFETY: the session protects the display.
                        unsafe {
                            lvgl::lv_display_set_resolution(
                                lvgl::lv_display_get_default(),
                                width,
                                height,
                            );
                        }
                    })
                    .unwrap();
                failures.update(&mut guard);
                guard
                    .with_lvgl(|_| {
                        // SAFETY: the session protects the screen and the dialog.
                        unsafe {
                            let backdrop = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), -1);
                            let message_box = lvgl::lv_obj_get_child(backdrop, 0);
                            let content = lvgl::lv_msgbox_get_content(message_box);
                            let label = lvgl::lv_obj_get_child(content, 0);
                            let text = core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(label));
                            assert!(
                                text.to_str()
                                    .unwrap()
                                    .ends_with(&format!("{last_line}\nExit status: 101"))
                            );

                            lvgl::lv_obj_update_layout(label);
                            let mut area = lvgl::lv_area_t::default();
                            lvgl::lv_obj_get_coords(label, &mut area);
                            let bottom = area.y2;
                            assert!(lvgl::lv_obj_area_is_visible(label, &mut area));
                            let font = lvgl::lv_obj_get_style_text_font(
                                label,
                                lvgl::lv_part_t_LV_PART_MAIN,
                            );
                            // The bottom of the label is not clipped, and at least two
                            // lines, the output and the exit status, are visible.
                            assert!(
                                area.y2 == bottom
                                    && area.y2 - area.y1 + 1
                                        >= 2 * lvgl::lv_font_get_line_height(font),
                                "{width}x{height}: the end of {output:?} is hidden"
                            );
                        }
                    })
                    .unwrap();
                failures.close(&mut guard);
            }
        }
    }
}
