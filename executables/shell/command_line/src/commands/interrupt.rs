//! The wait that ends when the task of a command must stop.

use core::{
    future::{Future, poll_fn},
    num::NonZeroUsize,
    pin::Pin,
    task::Poll,
};
use xila::task::{Manager, TaskIdentifier};

/// The exit status of a command that a stop request ended.
pub(crate) const STOPPED_STATUS: NonZeroUsize = NonZeroUsize::new(130).unwrap();

/// The stop request of the task that runs a command: Control+C, the command
/// `stop` or the shutdown. It does not borrow the command context, so a command
/// can use the context while it waits.
///
/// The default value is never requested.
#[derive(Clone, Copy, Default)]
pub(crate) struct StopRequest {
    task: Option<(&'static Manager, TaskIdentifier)>,
}

impl StopRequest {
    pub(crate) fn new(task_manager: &'static Manager, task: TaskIdentifier) -> Self {
        Self {
            task: Some((task_manager, task)),
        }
    }

    pub(super) fn requested(self) -> bool {
        self.task
            .is_some_and(|(task_manager, task)| task_manager.termination_requested(task))
    }

    /// Wait for `wait`, or return `None` after a stop request. The caller then
    /// drops the future, so the future must be safe to drop at each await point.
    ///
    /// The future is a trait object, so that all futures with the same output
    /// share this code.
    pub(super) async fn unless<T>(
        self,
        mut wait: Pin<&mut (dyn Future<Output = T> + '_)>,
    ) -> Option<T> {
        // A stop signal wakes this task even when `wait` is pending.
        poll_fn(|context| {
            if self.requested() {
                Poll::Ready(None)
            } else {
                wait.as_mut().poll(context).map(Some)
            }
        })
        .await
    }
}
