//! Waits that the tests of the graphical shell share.

use core::time::Duration;
use std::time::Instant;
use xila::{graphics, task};

// A negative result can be true before the desk handles the input.
// Check it throughout several desk updates and a panel animation.
pub async fn observe_unchanged(mut check: impl AsyncFnMut()) {
    let deadline = Instant::now() + Duration::from_millis(400);
    loop {
        check().await;
        if Instant::now() >= deadline {
            return;
        }
        task::sleep(Duration::from_millis(10)).await;
    }
}

pub async fn wait_for<T>(phase: &str, mut condition: impl AsyncFnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = condition().await {
            return value;
        }
        assert!(Instant::now() < deadline, "Timed out waiting for {phase}");
        task::sleep(Duration::from_millis(10)).await;
    }
}

pub async fn wait_for_graphics<T>(
    manager: &graphics::Manager,
    phase: &str,
    mut condition: impl FnMut() -> Option<T>,
) -> T {
    wait_for(phase, async || {
        manager.lock_function(|| Ok(condition())).await.unwrap()
    })
    .await
}
