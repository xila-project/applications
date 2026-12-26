//! Open a file with an application that lists its extension in its shortcut.

use alloc::{ffi::CString, format, string::String, vec, vec::Vec};
use core::ffi::CStr;
use embedded_i18n::t;
use xila::{
    executable::{self, Standard},
    file_system::PathOwned,
    graphics::modal_dialog::{DefaultButton, DialogOptions, DialogStatus},
    io_error,
    log::warning,
    virtual_file_system::File,
};
use xila_shell_shortcut::{Opener, Shortcut, find_openers};

use crate::FileManager;

const NULL_DEVICE: &str = "/devices/standard_io/null";

/// The most characters of the name of a shortcut that a question shows.
const NAME_LENGTH: usize = 32;

/// The name of a shortcut as a text of one short line. A package chooses it
/// freely, and a line end or a NUL would hide the rest of the question.
fn printable(name: &str) -> String {
    name.chars()
        .take(NAME_LENGTH)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

impl FileManager {
    pub(super) async fn open_file(&mut self, path: &str) {
        let name = path.rsplit('/').next().unwrap_or_default();
        let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
        let extension = extension.to_ascii_lowercase();
        let name = CString::new(name).unwrap_or_default();
        let mut openers = find_openers(self.context(), path).await;
        if openers.is_empty() {
            self.show_message(&name, t!(c"open.no_application")).await;
            return;
        }
        // One application starts without a question only if no package owns
        // its shortcut, which only root writes, or the user chose its package
        // for this type before. A package can list any type and can use any
        // identifier.
        let mut known = false;
        if let [Opener { package, .. }] = openers.as_slice() {
            known = match package {
                Some(package) => self.is_chosen(package, &extension).await,
                None => true,
            };
        }
        let index = if known {
            0
        } else if let Some(index) = self.choose_opener(&name, &openers).await {
            index
        } else {
            return;
        };
        let opener = openers.swap_remove(index);
        if !known && let Some(package) = &opener.package {
            self.remember_choice(package, &extension).await;
        }
        if let Err(error) = self.launch(opener.shortcut, path).await {
            warning!("Failed to open {path}: {error:?}");
            self.show_message(&name, t!(c"open.failed")).await;
        }
    }

    /// Ask which application opens the file. The message gives the package of
    /// each one before its name, which the package chooses. A dialog has at
    /// most three buttons, so more than two applications take several dialogs.
    async fn choose_opener(&mut self, name: &CStr, openers: &[Opener]) -> Option<usize> {
        let mut first = 0;
        loop {
            let rest = &openers[first..];
            let shown = if rest.len() > 2 { 1 } else { rest.len() };
            let mut message = String::from(t!("open.choose"));
            let mut labels = Vec::new();
            for opener in &rest[..shown] {
                let name = printable(&opener.shortcut.name);
                message.push('\n');
                if let Some(package) = &opener.package {
                    message.push_str(package);
                    message.push_str(": ");
                }
                message.push_str(&name);
                labels.push(CString::new(name).unwrap_or_default());
            }
            let message = CString::new(message).unwrap_or_default();
            let more = rest.len() > shown;
            let mut buttons = vec![DefaultButton::Cancel.label()];
            buttons.extend(labels.iter().map(CString::as_c_str));
            if more {
                buttons.push(t!(c"open.more"));
            }
            let options = DialogOptions {
                title: name,
                message: &message,
                buttons: &buttons,
                destructive: false,
            };
            match self.dialog(options).await {
                Ok(DialogStatus::Button(1)) => return Some(first),
                Ok(DialogStatus::Button(2)) if more => first += 1,
                Ok(DialogStatus::Button(2)) => return Some(first + 1),
                _ => return None,
            }
        }
    }

    /// The file that records that the user of the File Manager chose `package`
    /// for `extension`. No package identifier contains `+`, so the first `+` of
    /// the name ends the identifier.
    async fn choice_path(&self, package: &str, extension: &str) -> Option<PathOwned> {
        let context = self.context();
        let task = context.task_manager.get_current_task_identifier().await;
        let user = context.task_manager.get_user(task).ok()?;
        context
            .virtual_file_system
            .ensure_user_application_directories(task, user, "file_manager")
            .await
            .ok()?
            .append("configuration")?
            .append(&format!("{package}+{extension}"))
    }

    async fn is_chosen(&self, package: &str, extension: &str) -> bool {
        let Some(path) = self.choice_path(package, extension).await else {
            return false;
        };
        let context = self.context();
        let task = context.task_manager.get_current_task_identifier().await;
        context
            .virtual_file_system
            .get_link_statistics_for_task(task, &path)
            .await
            .is_ok()
    }

    /// A failure only brings the question back at the next time.
    async fn remember_choice(&self, package: &str, extension: &str) {
        let context = self.context();
        let task = context.task_manager.get_current_task_identifier().await;
        let result = match self.choice_path(package, extension).await {
            Some(path) => File::write_to_path(context.virtual_file_system, task, &path, &[]).await,
            None => Err(io_error::Kind::InvalidPath),
        };
        if let Err(error) = result {
            warning!("Failed to record the choice of {package}: {error:?}");
        }
    }

    async fn show_message(&mut self, title: &CStr, message: &CStr) {
        let options = DialogOptions {
            title,
            message,
            buttons: &[DefaultButton::Ok.label()],
            destructive: false,
        };
        let _ = self.dialog(options).await;
    }

    /// Start the application of `shortcut` for the file at `path`.
    async fn launch(&self, mut shortcut: Shortcut, path: &str) -> executable::Result<()> {
        let context = self.context();
        shortcut.add_file(path);
        let (command, arguments) = shortcut.take_launch();
        let task = context.task_manager.get_current_task_identifier().await;
        let standard = Standard::open(
            &NULL_DEVICE,
            &NULL_DEVICE,
            &NULL_DEVICE,
            task,
            context.virtual_file_system,
            context,
        )
        .await?;
        // The application continues when the File Manager ends.
        executable::execute(context, &*command, arguments, standard, None).await?;
        Ok(())
    }
}
