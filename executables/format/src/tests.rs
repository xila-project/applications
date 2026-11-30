use super::{Command, confirm, parse};
use alloc::{string::String, vec::Vec};
use core::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

const DEVICE: &str = "/devices/storage/sd_card";

fn arguments(parts: &[&str]) -> Vec<String> {
    parts.iter().copied().map(String::from).collect()
}

#[test]
fn accepts_an_absolute_device_path_and_explicit_yes() {
    assert_eq!(
        parse(&arguments(&[DEVICE])),
        Ok(Command::Format {
            device: DEVICE,
            yes: false
        })
    );
    assert_eq!(
        parse(&arguments(&["--yes", DEVICE])),
        Ok(Command::Format {
            device: DEVICE,
            yes: true
        })
    );
    assert_eq!(parse(&arguments(&["--help"])), Ok(Command::Help));
}

#[test]
fn rejects_ambiguous_or_invalid_arguments() {
    for parts in [
        &[][..],
        &["--yes"],
        &[DEVICE, "--force"],
        &["sd_card"],
        &["/"],
        &["/devices/\ncard"],
    ] {
        assert!(parse(&arguments(parts)).is_err());
    }
}

fn confirmed(input: &[u8]) -> bool {
    let mut input = input.iter().copied();
    let mut confirmation = pin!(confirm(DEVICE, async || Ok(input.next())));
    match confirmation
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(Ok(confirmed)) => confirmed,
        _ => panic!("confirmation did not consume the available input"),
    }
}

#[test]
fn requires_the_complete_device_path_and_a_line_ending() {
    assert!(confirmed(b"/devices/storage/sd_card\n"));
    assert!(confirmed(b"/devices/storage/sd_card\r\n"));
    for input in [
        &b"/devices/storage/sd_card"[..],
        b"/devices/storage/sd_card_extra\n",
        b"/devices/storage/other\n/devices/storage/sd_card\n",
        b"yes\n",
        b"\n",
        b"",
    ] {
        assert!(!confirmed(input));
    }
}
