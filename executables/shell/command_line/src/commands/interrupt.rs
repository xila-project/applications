//! The wait of a command that Control+C can stop.

#[cfg(feature = "terminal-interrupt")]
use core::{future::Future, pin::Pin, task::Poll};

/// The stop request of the task that runs a command. It does not borrow the
/// command context, so a command can use the context while it waits.
///
/// Without the `terminal-interrupt` feature, it has no data and each wait runs
/// to its end. The default value is never requested.
#[derive(Clone, Copy, Default)]
pub struct StopRequest {
    #[cfg(feature = "terminal-interrupt")]
    task: Option<(&'static xila::task::Manager, xila::task::TaskIdentifier)>,
}

impl StopRequest {
    #[cfg(feature = "terminal-interrupt")]
    pub(super) fn new(
        task_manager: &'static xila::task::Manager,
        task: xila::task::TaskIdentifier,
    ) -> Self {
        Self {
            task: Some((task_manager, task)),
        }
    }

    #[cfg(feature = "terminal-interrupt")]
    pub(super) fn requested(self) -> bool {
        self.task
            .is_some_and(|(task_manager, task)| task_manager.termination_requested(task))
    }

    /// Wait for `wait`, or return `None` after a stop request. Use the
    /// `unless_stopped` macro, which drops the future.
    ///
    /// The future is a trait object, so that all commands with the same output
    /// share this code.
    #[cfg(feature = "terminal-interrupt")]
    pub(super) async fn unless<T>(self, mut wait: Pin<&mut dyn Future<Output = T>>) -> Option<T> {
        // A stop signal wakes this task even when `wait` is pending.
        core::future::poll_fn(|context| {
            if self.requested() {
                Poll::Ready(None)
            } else {
                wait.as_mut().poll(context).map(Some)
            }
        })
        .await
    }
}

/// Wait for `$wait`. After a stop request, drop `$wait` and give `$stopped`.
/// Use it only for a future that is safe to drop at each await point.
///
/// This is a macro, so that a build without the `terminal-interrupt` feature has
/// only `$wait.await`. An `async` wrapper costs flash in each build.
macro_rules! unless_stopped {
    ($stop:expr, $wait:expr, $stopped:expr $(,)?) => {{
        #[cfg(feature = "terminal-interrupt")]
        let output = match $stop.unless(core::pin::pin!($wait)).await {
            Some(output) => output,
            None => $stopped,
        };
        #[cfg(not(feature = "terminal-interrupt"))]
        let output = {
            let _ = $stop;
            $wait.await
        };
        output
    }};
}
pub(super) use unless_stopped;
