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
                let mut message = t!("errors.exit_status", status = status).to_string();
                if let Some(file) = application.error {
                    capture::append(file, &mut message);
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
