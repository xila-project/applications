//! The exit statuses of the command (decision record 0107).
//!
//! A program on a computer, for example `xila device` or a web page, starts
//! `package` and must tell the person what to do. The README has the numbers.
//! They do not change, and a later version can add a number.

use alloc::string::ToString;
use core::num::NonZeroUsize;

use xila::io_error::Kind;

/// One line for each part of a message: the status, then the part. The first part
/// that agrees counts. A problem without a line has the status 1.
///
/// The parts are short because they are in flash memory one more time. Each one has
/// a space, so that the name of a package cannot agree. The tests compare them with
/// the messages of the installer and of the package manager library.
const PROBLEMS: &[u8] = b"\
7 at each boot
2contiguous space
3 is running
3 interrupted 
4 expir
4 accepted one
1enough memory
5 rejected: 
5verification failed
5registry entry
5the pinned one
5package key 
6not a WASI
6 targets 
6requires Xila
6 not found for 
6 capabilities;
6 this firmware";

/// Whether `text` has `part`.
pub(crate) fn contains(text: &str, part: &[u8]) -> bool {
    text.as_bytes()
        .windows(part.len())
        .any(|window| window == part)
}

/// The exit status for the message `problem`.
pub(crate) fn exit_status(problem: &str) -> NonZeroUsize {
    // The text of this problem is translated.
    let status = if contains(problem, Kind::NoSpace.to_string().as_bytes()) {
        b'2'
    } else {
        PROBLEMS
            .split(|byte| *byte == b'\n')
            .filter_map(|line| line.split_first())
            .find(|(_, part)| contains(problem, part))
            .map_or(b'1', |(status, _)| *status)
    };
    NonZeroUsize::MIN.saturating_add(usize::from(status - b'1'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        install,
        repository::{refused, rejected},
        transaction,
    };
    use alloc::{format, string::String, vec::Vec};
    use xila_package_manager::{
        installation::{Error, Mode},
        trust,
    };

    #[track_caller]
    fn check(status: usize, problem: &str) {
        assert_eq!(exit_status(problem).get(), status, "{problem}");
    }

    #[test]
    fn each_message_of_the_installer_has_its_status() {
        for (status, problem) in [
            (1, ""),
            (1, "unknown repository example"),
            (3, transaction::BUSY_PROBLEM),
            (5, install::PACKAGE_MISMATCH),
            (5, install::ARCHIVE_MISMATCH),
            #[cfg(any(feature = "fleet", feature = "package-rollback"))]
            (5, transaction::OTHER_ARCHIVE),
            (6, install::NOT_WASI),
            (6, install::CAPABILITIES_REFUSED),
            #[cfg(not(feature = "package-services"))]
            (6, install::HAS_SERVICES),
            (2, concat!(text!(code_store_full), ": it needs 4 bytes")),
            (7, concat!(text!(services), ", as a user")),
            (5, concat!(text!(archive_rejected), "InvalidSignature")),
            (5, concat!(text!(verification), "HashMismatch")),
            (6, concat!(text!(targets), "a, this device runs b")),
            (6, concat!(text!(requires), "0.2, running Xila 0.1")),
            (6, concat!("a.b 1.0.0", text!(no_match), "a or b")),
        ] {
            check(status, problem);
        }
    }

    #[test]
    fn a_full_storage_has_its_status_in_each_step() {
        let full = format!("{}: {}", install::WRITE_FAILED, Kind::NoSpace);
        check(2, &full);
        check(2, &format!("a.b: root.json rejected: {full}"));
        let library: Error<String> = Error::Storage(full);
        check(2, &refused("cannot install a.b", library, Mode::Install));
        check(
            1,
            &format!("{}: {}", install::WRITE_FAILED, Kind::InputOutput),
        );
    }

    #[test]
    fn each_error_of_the_library_has_its_status() {
        for (status, problem) in [
            (1, trust::Error::OutOfMemory),
            (4, trust::Error::Expired),
            (4, trust::Error::Rollback),
            (5, trust::Error::InvalidSignature),
            (5, trust::Error::NotListed),
            (5, trust::Error::Unauthorized),
            (5, trust::Error::UnsupportedSuite),
            (5, trust::Error::Withdrawn),
        ] {
            check(status, &rejected("example", "index.json", problem));
        }
        let key = Error::PackageKey(trust::Error::Unauthorized);
        for (status, problem) in [
            (1, Error::NotInstalled),
            (1, Error::AlreadyInstalled { version: None }),
            (3, Error::Pending),
            (5, key),
        ] {
            check(
                status,
                &refused("cannot upgrade a.b", problem, Mode::Upgrade),
            );
        }
    }

    /// The name of a package or of a file cannot select a status.
    #[test]
    fn each_part_has_a_space() {
        let parts: Vec<_> = PROBLEMS.split(|byte| *byte == b'\n').collect();
        for part in parts {
            assert!((b'1'..=b'7').contains(&part[0]));
            assert!(part[1..].contains(&b' '), "{}", part.escape_ascii());
        }
    }
}
