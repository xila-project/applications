//! Frames of the console protocol at a login prompt.
//!
//! See decision record 0104, and record 0469 of Core.

use crate::{
    Error, Result, Shell,
    commands::execute::{start_executable, wait_for_end},
};
use alloc::{string::String, vec};
use console_protocol::{FRAME_PREFIX, Frame, Message, NO_REQUEST, decode_frame};
use xila::{
    executable::Launch,
    file_system::Path,
    users::{GroupIdentifier, UserIdentifier},
};

const RESPONDER: &str = "/applications/executables/transfer";

/// Length of the Base64 text of `Hello`. This frame is the same in each version.
const HELLO_TEXT: usize = 12;

/// Whether the line starts as a frame does. It is then never a name or a password.
pub(super) fn is_frame(line: &str) -> bool {
    line.as_bytes().starts_with(FRAME_PREFIX)
}

/// Remove the text before a frame when `line` ends with the prefix of a frame.
/// The frame thus always starts the line, and `Hello` fits in the buffer of a name.
pub(super) fn start_frame(line: &mut String) {
    if line.as_bytes().ends_with(FRAME_PREFIX) {
        line.clear();
        line.extend(FRAME_PREFIX.iter().copied().map(char::from));
    }
}

/// The `Hello` frame at the end of the line. Other text can come before it,
/// for example a name that a person did not complete.
pub(super) fn find_hello(line: &str) -> Option<&str> {
    let start = line.len().checked_sub(FRAME_PREFIX.len() + HELLO_TEXT)?;
    let frame = line.get(start..)?;
    let mut text: [u8; HELLO_TEXT] = frame
        .as_bytes()
        .strip_prefix(FRAME_PREFIX)?
        .try_into()
        .ok()?;
    match decode_frame(&mut text) {
        Ok(Frame {
            number,
            message: Ok(Message::Hello { .. }),
        }) if number != NO_REQUEST => Some(frame),
        _ => None,
    }
}

impl Shell {
    /// Start the responder for the host that sent `hello`, and wait for its end.
    ///
    /// The responder runs as root and gives no right before the host signs in.
    /// Only the login shell calls this function, and it needs the root identity
    /// itself: the launch gives the identity without a check.
    pub(crate) async fn manage_console(&mut self, hello: String) -> Result<()> {
        let task_manager = self.context.task_manager;
        if task_manager.get_user(self.task) != Ok(UserIdentifier::ROOT) {
            return Err(Error::PermissionDenied);
        }
        let standard = self
            .standard
            .duplicate()
            .await
            .map_err(Error::FailedToOpenFile)?;
        // The mark of a granted identity stays on the programs that the session
        // starts, so that the runtimes of untrusted code refuse to run as root.
        let launch = Launch::default().with_identity(UserIdentifier::ROOT, GroupIdentifier::ROOT);
        #[cfg(feature = "terminal-interrupt")]
        let launch = launch.with_parent_interrupts();
        #[cfg(feature = "terminal-interrupt")]
        let selected = self.select_terminal(true).await.is_ok();
        // The responder writes its own errors.
        let result = wait_for_end(start_executable(
            self.context,
            Path::from_str(RESPONDER),
            vec!["sign-in".into(), hello],
            standard,
            launch,
        ))
        .await;
        #[cfg(feature = "terminal-interrupt")]
        if selected {
            let _ = self.select_terminal(false).await;
            // An interrupt for the responder must not end the login.
            let _ = task_manager.take_interrupt(self.task);
        }
        result.map(|_| ())
    }
}
