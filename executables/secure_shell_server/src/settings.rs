//! The settings of the owner: marker files, and the requests of the command to
//! the server.

use core::{
    future::{Future, poll_fn},
    task::Poll,
};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use portable_atomic::{AtomicBool, Ordering};
use xila::{
    executable::ExecutableContext,
    file_system::{AccessFlags, CreateFlags, Flags, Path, Permissions},
    io_error::{Kind, Result},
    task::TaskIdentifier,
};

/// Marker file: the server accepts connections.
pub(crate) const MARKER_PATH: &str = "/configuration/system/owner-secure_shell_enabled";
/// Marker file: an account can sign in with its password.
pub(crate) const PASSWORDS_MARKER_PATH: &str =
    "/configuration/system/owner-secure_shell_passwords_enabled";

/// The settings changed. The server reads them again.
pub(crate) static CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();
/// [`Change::EndSessions`] waits for the server.
pub(crate) static END_SESSIONS: AtomicBool = AtomicBool::new(false);
/// [`Change::HostKey`] waits for the server.
pub(crate) static NEW_HOST_KEY: AtomicBool = AtomicBool::new(false);

/// What a command changed in the files of the server.
#[derive(Clone, Copy)]
pub(crate) enum Change {
    Marker,
    /// The marker is absent, and the open sessions also end.
    EndSessions,
    /// The file of the host key is absent.
    HostKey,
}

/// Tell the server to read its files again.
pub(crate) fn apply(change: Change) {
    match change {
        Change::Marker => {}
        Change::EndSessions => END_SESSIONS.store(true, Ordering::Release),
        Change::HostKey => NEW_HOST_KEY.store(true, Ordering::Release),
    }
    CHANGED.signal(());
}

/// Whether root made the marker file.
pub(crate) async fn is_marked(
    context: &ExecutableContext,
    task: TaskIdentifier,
    marker: &str,
) -> bool {
    context
        .virtual_file_system
        .is_controlled_by_root(task, Path::from_str(marker))
        .await
        .unwrap_or(false)
}

/// Make or remove a file of the settings. Its current state is not an error.
pub(crate) async fn set_marker(
    context: &ExecutableContext,
    task: TaskIdentifier,
    marker: &str,
    enabled: bool,
) -> Result<()> {
    let file_system = context.virtual_file_system;
    if enabled {
        let flags = Flags::new(
            AccessFlags::Write,
            Some(CreateFlags::CREATE_EXCLUSIVE),
            None,
        );
        let permissions = Permissions::from_octal(0o644).ok_or(Kind::InvalidArgument)?;
        match file_system
            .open_with_permissions(&marker, flags, task, permissions)
            .await
        {
            Ok(file) => file.close(file_system).await,
            Err(Kind::AlreadyExists) if is_marked(context, task, marker).await => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        match file_system.remove(task, Path::from_str(marker)).await {
            Err(Kind::NotFound) => Ok(()),
            result => result,
        }
    }
}

/// Wait for a request to stop `task`. The signal wakes the task.
pub(crate) fn wait_for_stop(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> impl Future<Output = ()> {
    poll_fn(move |_| {
        if context.task_manager.termination_requested(task) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{HOST_KEY_PATH, HOST_KEY_TEMPORARY_PATH};

    #[test]
    fn a_factory_reset_removes_each_file() {
        for path in [
            HOST_KEY_PATH,
            HOST_KEY_TEMPORARY_PATH,
            MARKER_PATH,
            PASSWORDS_MARKER_PATH,
        ] {
            assert!(path.starts_with("/configuration/system/owner-"), "{path}");
        }
    }
}
