//! SSH server of Xila.
//!
//! The server opens the command-line shell with the identity of the account that
//! signed in. An Ed25519 key in `~/.ssh/authorized_keys` opens an account. A
//! password opens it only after `secure_shell enable passwords`.
//!
//! A board runs [`run`] in a root task and mounts [`SecureShellExecutable`], the
//! command that changes the settings.

#![no_std]

extern crate alloc;

mod connection;
mod keys;
mod limits;
mod server;
mod session;
mod settings;

use alloc::{boxed::Box, format, string::String, vec::Vec};
use core::num::NonZeroUsize;
use embedded_i18n::t;
use xila::{
    executable::{ExecutableContext, ExecutableTrait, MainFuture, Standard},
    io_error::Kind,
    task::TaskIdentifier,
    users::UserIdentifier,
};

pub use limits::MAXIMUM_CONNECTIONS;
pub use server::{PORT, run};
use settings::{Change, MARKER_PATH, PASSWORDS_MARKER_PATH, apply, is_marked, set_marker};

embedded_i18n::i18n!("locales");

pub struct SecureShellExecutable;

impl ExecutableTrait for SecureShellExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(main(standard, arguments))
    }
}

async fn status(context: &ExecutableContext, task: TaskIdentifier) -> String {
    let server = match is_marked(context, task, MARKER_PATH).await {
        true if !server::is_running() => t!("status.not_running"),
        true if !server::is_accepting() => t!("status.not_accepting"),
        true => t!("status.enabled"),
        false => t!("status.disabled"),
    };
    let passwords = if is_marked(context, task, PASSWORDS_MARKER_PATH).await {
        t!("status.enabled")
    } else {
        t!("status.disabled")
    };
    format!(
        "{}\n{}",
        t!("status.server", state = server),
        t!("status.passwords", state = passwords)
    )
}

async fn main(
    mut standard: Standard<'static>,
    arguments: Vec<String>,
) -> core::result::Result<(), NonZeroUsize> {
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let (file, enabled, change) = match words.as_slice() {
        ["status"] => {
            let text = status(context, task).await;
            let _ = standard.out().write_line(text.as_bytes()).await;
            return Ok(());
        }
        ["fingerprint"] => ("", false, Change::Marker),
        ["enable"] => (MARKER_PATH, true, Change::Marker),
        ["disable"] => (MARKER_PATH, false, Change::Marker),
        ["disable", "--now"] => (MARKER_PATH, false, Change::EndSessions),
        ["enable", "passwords"] => (PASSWORDS_MARKER_PATH, true, Change::Marker),
        ["disable", "passwords"] => (PASSWORDS_MARKER_PATH, false, Change::Marker),
        // The server makes the new key.
        ["renew-host-key"] => (keys::HOST_KEY_PATH, false, Change::HostKey),
        _ => {
            let usage = t!("help.usage");
            let _ = standard.error().write_line(usage.as_bytes()).await;
            return Err(NonZeroUsize::new(2).unwrap_or(NonZeroUsize::MIN));
        }
    };
    let user = context.task_manager.get_user(task);
    let error = if !matches!(user, Ok(UserIdentifier::ROOT)) {
        String::from(t!("errors.root_required"))
    } else if file.is_empty() {
        match keys::load_host_key(context, task).await {
            Ok(key) => {
                let text = keys::fingerprint(key.verifying_key().as_bytes());
                let _ = standard.out().write_line(text.as_bytes()).await;
                return Ok(());
            }
            Err(Kind::NotFound) => String::from(t!("errors.no_host_key")),
            Err(error) => format!("{error}"),
        }
    } else {
        match set_marker(context, task, file, enabled).await {
            Ok(()) => {
                apply(change);
                return Ok(());
            }
            Err(error) => format!("{error}"),
        }
    };
    let text = format!("secure_shell: {error}");
    let _ = standard.error().write_line(text.as_bytes()).await;
    Err(NonZeroUsize::MIN)
}
