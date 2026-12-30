//! The message of a connection that fails without the network time, and the
//! result of a search that reads no index.

use super::*;
use xila::{
    io_error::Kind,
    time::{ClockSource, RealtimeSample},
};

#[task::test]
async fn a_missing_network_time_has_a_clear_message() {
    let device = Device::new().await;
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&Fixture::native("1.0.0", &signer(1))]);
    let time = device.standard.context.time_manager;
    let host = REGISTRY.strip_prefix("https://").unwrap();
    let clear = "The device has no network time yet. Try again in a minute.";
    // (network time, failure of the connection, problem in the message)
    for (network_time, failure, problem) in [
        (false, Kind::InvalidState, clear.into()),
        (
            false,
            Kind::ConnectionReset,
            Kind::ConnectionReset.to_string(),
        ),
        (true, Kind::InvalidState, Kind::InvalidState.to_string()),
    ] {
        if network_time {
            time.set_realtime(RealtimeSample {
                timestamp: time.realtime_now().unwrap(),
                source: ClockSource::Network,
                resolution: core::time::Duration::from_secs(1),
                accuracy: None,
            })
            .unwrap();
        }
        registry.pages.lock().unwrap().failure = Some(failure);
        let expected = format!("skipping repository xila: connection to {host} failed: {problem}");

        // Without an index, the search does not say that no package exists.
        let (status, output, errors) = status(&device, &["search"]).await;
        assert_eq!(status, 0, "{errors}");
        assert_eq!(output, "");
        assert_eq!(errors, format!("package: {expected}\n"));
    }

    registry.pages.lock().unwrap().failure = None;
    let (status, output, errors) = status(&device, &["search", "absent"]).await;
    assert_eq!(status, 0, "{errors}");
    assert_eq!(output, "No package found.\n");
    assert_eq!(errors, "");
}
