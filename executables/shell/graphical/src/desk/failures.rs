use alloc::{
    collections::VecDeque,
    ffi::CString,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    graphics::{
        self,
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
                let mut message =
                    t!("errors.exit_status", status = status.unsigned_abs()).to_string();
                if let Some(file) = application.error {
                    let tail = capture::read_tail(file);
                    if !tail.is_empty() {
                        message.push('\n');
                        message.push_str(&visible_tail(&tail));
                    }
                }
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

/// Lines and bytes of an error tail that fit in the dialog. On a 320x240
/// display the dialog shows about four lines; the newest output, usually the
/// cause of the failure, must stay visible.
const MAX_VISIBLE_LINES: usize = 4;
const MAX_VISIBLE_BYTES: usize = 200;

/// Keep the last lines that fit. A line longer than the byte budget is cut to
/// its end, at a character boundary.
fn visible_tail(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0;
    for line in text.split('\n').rev() {
        if kept.len() == MAX_VISIBLE_LINES {
            break;
        }
        let needed = line.len() + usize::from(!kept.is_empty());
        if used + needed > MAX_VISIBLE_BYTES {
            if kept.is_empty() {
                let mut start = line.len().saturating_sub(MAX_VISIBLE_BYTES);
                while !line.is_char_boundary(start) {
                    start += 1;
                }
                kept.push(&line[start..]);
            }
            break;
        }
        used += needed;
        kept.push(line);
    }
    kept.reverse();
    kept.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{MAX_VISIBLE_BYTES, visible_tail};
    use alloc::{format, vec::Vec};

    #[test]
    fn short_text_is_kept_whole() {
        assert_eq!(visible_tail("one\ntwo"), "one\ntwo");
        assert_eq!(visible_tail(""), "");
    }

    #[test]
    fn only_the_last_lines_are_kept() {
        let text = (0..10)
            .map(|index| format!("line{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(visible_tail(&text), "line6\nline7\nline8\nline9");
    }

    #[test]
    fn a_long_line_is_cut_to_its_end() {
        let tail = visible_tail(&"x".repeat(500));
        assert_eq!(tail.len(), MAX_VISIBLE_BYTES);
        assert!(tail.chars().all(|character| character == 'x'));
    }

    #[test]
    fn the_cut_stays_on_a_character_boundary() {
        let text = format!("{}x", "é".repeat(101));
        let tail = visible_tail(&text);
        assert!(tail.len() <= MAX_VISIBLE_BYTES);
        assert!(tail.ends_with('x'));
        assert!(tail.is_char_boundary(tail.len()));
    }
}
