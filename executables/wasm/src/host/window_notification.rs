use core::{future::Future, pin::pin, task::Poll};
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, signal::Signal};
use embassy_time::Instant;
use portable_atomic_util::{Arc, task::Wake};

use super::{error::Result, shutdown_poll_deadline};

#[derive(Default)]
pub(super) struct Notification(Signal<CriticalSectionRawMutex, ()>);

impl Wake for Notification {
    fn wake(this: Arc<Self>) {
        Self::wake_by_ref(&this);
    }

    fn wake_by_ref(this: &Arc<Self>) {
        this.0.signal(());
    }
}

impl Notification {
    pub(super) async fn wait<F: Future<Output = Result<()>>>(
        &self,
        deadline: Option<Instant>,
        mut check_stop: impl FnMut() -> F,
    ) -> Result<()> {
        let mut window = pin!(self.0.wait());
        loop {
            let mut wake = pin!(xila::task::wait_for_wake(shutdown_poll_deadline(deadline)));
            let notified = core::future::poll_fn(|context| {
                if window.as_mut().poll(context).is_ready() {
                    return Poll::Ready(true);
                }
                wake.as_mut().poll(context).map(|()| false)
            })
            .await;
            if notified || deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Ok(());
            }
            check_stop().await?;
        }
    }
}
