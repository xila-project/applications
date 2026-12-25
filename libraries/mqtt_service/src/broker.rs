//! The reason of a failure of the broker, and the delay before the next
//! connection.

use core::{num::NonZeroU16, time::Duration};
use io_error::Kind;
use std::{format, string::String};

/// A session of this length sets the delay back to the first one. A broker that
/// accepts a session and then closes it gets a longer delay each time.
const STABLE_SESSION: Duration = Duration::from_secs(60);
const FIRST_DELAY: Duration = Duration::from_secs(1);
const LONGEST_DELAY: Duration = Duration::from_secs(60);

/// The time to wait before the next connection, after a session of the length
/// `session`. `previous` is the last such time.
pub fn next_delay(previous: Duration, session: Duration) -> Duration {
    if session >= STABLE_SESSION {
        return FIRST_DELAY;
    }
    (2 * previous).clamp(FIRST_DELAY, LONGEST_DELAY)
}

/// What a session did when it ended.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Connect,
    Subscribe,
    Serve,
}

/// Explains the number of the last event of a session to a person who can
/// correct the network, the broker or the configuration.
pub fn reason(error: Option<NonZeroU16>, step: Step) -> String {
    let number = error.map_or(0, NonZeroU16::get);
    let Ok(kind) = Kind::try_from(number) else {
        return format!("the session ended with the error {number:#06x}");
    };
    match kind {
        Kind::ProtocolError => match step {
            Step::Connect => {
                "the broker refused the session: check the user name, the password and the client \
                 identifier"
            }
            Step::Subscribe => "the broker refused the subscription: check the rights of the user",
            Step::Serve => "the broker refused a topic: check the rights of the user",
        },
        Kind::ConnectionRefused => "no broker listens on this port",
        Kind::NameNotResolved | Kind::ResolverTemporaryFailure | Kind::ResolverFailure => {
            "the network does not know this host name"
        }
        Kind::NetworkDown | Kind::NetworkUnreachable => "this device has no network connection",
        Kind::HostUnreachable | Kind::TimedOut => "no answer",
        Kind::ConnectionReset | Kind::ConnectionAborted | Kind::BrokenPipe => {
            "the broker closed the connection, or the network is lost"
        }
        Kind::InvalidState => "a secure connection must wait for the time of the network",
        Kind::Unsupported => "this system has no secure connections",
        Kind::MessageTooLarge => "a message is too long for the MQTT device",
        _ => return format!("the session ended with the error {number:#06x}"),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delay_grows_until_a_session_is_stable() {
        let mut delay = Duration::ZERO;
        let mut next = |seconds| {
            delay = next_delay(delay, Duration::from_secs(seconds));
            delay.as_secs()
        };
        let delays: [u64; 8] = core::array::from_fn(|_| next(1));
        assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!([next(60), next(59)], [1, 2]);
    }

    #[test]
    fn a_reason_says_what_to_check() {
        let reason = |kind: Kind, step| super::reason(NonZeroU16::new(kind.id()), step);
        assert!(reason(Kind::ProtocolError, Step::Connect).contains("check the user name"));
        assert!(reason(Kind::ProtocolError, Step::Subscribe).contains("refused the subscription"));
        assert!(reason(Kind::ProtocolError, Step::Serve).contains("refused a topic"));
        assert_eq!(reason(Kind::TimedOut, Step::Connect), "no answer");
        assert!(reason(Kind::OutOfMemory, Step::Connect).ends_with("the error 0x0106"));
        assert!(super::reason(None, Step::Serve).ends_with("the error 0x0000"));
    }
}
