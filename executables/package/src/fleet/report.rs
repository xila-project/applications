//! The report of a check to the owner of the fleet (decision record 0100).
//!
//! Root writes [`DESTINATION`]. Without it, the device sends nothing. A failed
//! report is only a line in the log: it changes no package and no result.

use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use portable_atomic::{AtomicU32, Ordering::Relaxed};
use xila::{executable::ExecutableContext, task::TaskIdentifier};
use xila_package_manager::installation::Storage;
use xila_package_manifest::{
    MAX_MANIFEST_BYTES, Suite,
    fleet_report::{
        FleetReportEncoder, FleetReportReason as Reason, FleetReportResult, SavedFleetList,
        decode_fleet_report_destination,
    },
};
use xila_package_verification::Sha256Verifier;

use super::{LIST, MAX_LIST_FILE_BYTES, REJECTED};
use crate::{
    exit_status::contains,
    http, install, repository,
    transaction::{self, LAYOUT, VirtualStorage},
};

/// The address and the credential of the report. Only root can write it.
pub const DESTINATION: &str = "/configuration/system/packages/fleet.report";

/// The time in minutes after which the same report is sent again. The checks run
/// each hour at most 10 percent late, so the owner gets one report each day.
const INTERVAL: u32 = 22 * 60;
/// The number of times that the device sends one report during an interval. Each
/// check sends it one time at most.
const MAXIMUM_ATTEMPTS: u32 = 3;

/// The parts of a message that select its fixed word, for a program that shows
/// many devices. The installer gives only texts, and writes them with these
/// constants and with `text!`. The first part that agrees counts.
const PROBLEMS: &[(Reason, &[&str])] = &[
    // The registry adds its own text after this one.
    (Reason::NotListed, &[WITHDRAWN]),
    (
        Reason::DownloadFailed,
        &[
            http::CONNECTION,
            text!(not_found),
            text!(status),
            text!(too_large),
            http::HEAD_TOO_LARGE,
            http::NO_STATUS,
            http::NO_LOCATION,
            text!(redirect),
        ],
    ),
    (
        Reason::RegistryUnknown,
        &[text!(none_with_address), text!(several_with_address)],
    ),
    (Reason::NotListed, &[text!(no_match)]),
    (Reason::OtherSource, &[text!(installed_from)]),
    (Reason::KeyRefused, &[KEY_REFUSED]),
    #[cfg(feature = "package-services")]
    (Reason::ServicesRefused, &[text!(services)]),
    #[cfg(not(feature = "package-services"))]
    (Reason::ServicesRefused, &[install::HAS_SERVICES]),
    (
        Reason::Incompatible,
        &[install::NOT_WASI, text!(targets), text!(requires)],
    ),
    (
        Reason::VerificationFailed,
        &[
            // Each refusal has this form, also the ones about an archive.
            text!(rejected),
        ],
    ),
    (
        Reason::StorageFailed,
        &[
            STORAGE_FAILED,
            transaction::WRITE,
            text!(create),
            text!(write),
            repository::CREATE_DOWNLOAD,
            repository::WRITE_FAILED,
            install::CREATE_DIRECTORY,
            install::CREATE_FILE,
            install::CREATE_STAGING,
            install::WRITE_FAILED,
            install::WRITE_STALLED,
        ],
    ),
];
// These parts come from the package manager library. A test has its errors.
const WITHDRAWN: &str = "withdrawn by the registry";
const KEY_REFUSED: &str = "package key ";
const STORAGE_FAILED: &str = "storage failed";

fn reason(problem: &str) -> Reason {
    PROBLEMS
        .iter()
        .find(|(_, parts)| parts.iter().any(|part| contains(problem, part.as_bytes())))
        .map_or(Reason::Failed, |(reason, _)| *reason)
}

/// What one check found.
#[derive(Default)]
pub struct Findings {
    /// Whether the check compared a list, or its problem. `None` if it has no
    /// result, for example because the packages of the list wait.
    pub list: Option<Result<(), String>>,
    failed: Vec<(String, Reason)>,
}

impl Findings {
    /// The check compared nothing because of `problem`. Another package command
    /// that runs is not a problem for the owner.
    pub fn stopped(problem: &str) -> Self {
        Self {
            list: (problem != transaction::BUSY_PROBLEM).then(|| Err(problem.into())),
            failed: Vec::new(),
        }
    }

    pub fn failed(&mut self, name: &str, problem: &str) {
        self.failed.push((name.into(), reason(problem)));
    }
}

/// The last report that the device sent or tried to send. It is only in RAM, so
/// the device sends a report after each start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Last {
    /// Part of the digest of the report. It is not 0.
    digest: u32,
    /// The time of the first attempt, in minutes since the start.
    minute: u32,
    /// The number of failed attempts. 0 if the receiver has the report.
    attempts: u32,
}

static LAST: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];

impl Last {
    fn load() -> Self {
        let [digest, minute, attempts] = LAST.each_ref().map(|value| value.load(Relaxed));
        Self {
            digest,
            minute,
            attempts,
        }
    }

    fn store(self) {
        for (value, new) in LAST.iter().zip([self.digest, self.minute, self.attempts]) {
            value.store(new, Relaxed);
        }
    }

    /// The state if the next attempt fails, or `None` if the device must not send
    /// this report now.
    fn next(self, digest: u32, minute: u32) -> Option<Self> {
        if digest != self.digest || minute.wrapping_sub(self.minute) >= INTERVAL {
            return Some(Self {
                digest,
                minute,
                attempts: 1,
            });
        }
        (1..MAXIMUM_ATTEMPTS)
            .contains(&self.attempts)
            .then(|| Self {
                attempts: self.attempts + 1,
                ..self
            })
    }
}

fn sha256(bytes: &[u8]) -> Result<[u8; 32], String> {
    let mut hasher = Sha256Verifier::new();
    let digest = hasher.update(bytes).and_then(|()| hasher.finalize());
    digest.map_err(|_| "hashing failed".to_string())
}

/// A report that the device must send now.
pub struct Report {
    address: String,
    credential: String,
    text: String,
    /// The state if the attempt fails.
    next: Last,
}

/// Write the report of a check, or `None` if the device does not send it now.
/// The caller holds the package lock, so that no package changes. After a failed
/// recovery the lock is free, but the report then compares no package.
pub async fn prepare(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    findings: Findings,
) -> Option<Report> {
    let report = try_prepare(context, task, findings).await;
    report.unwrap_or_else(|problem| {
        warn(&problem);
        None
    })
}

/// Send a report of [`prepare`]. The caller must not hold the package lock or a
/// connection: the request can take [`http::REPORT_LIMIT`], and a second TLS
/// connection needs a large heap.
pub async fn send(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    report: Option<Report>,
) {
    let Some(Report {
        address,
        credential,
        text,
        next,
    }) = report
    else {
        return;
    };
    next.store();
    let credential = Some(credential).filter(|value| !value.is_empty());
    // On the heap only while it runs.
    match Box::pin(http::post(context, task, &address, credential, text)).await {
        Ok(()) => Last {
            attempts: 0,
            ..next
        }
        .store(),
        Err(problem) => warn(&problem),
    }
}

fn warn(problem: &str) {
    xila::log::warning!("Fleet report: {problem}");
}

async fn try_prepare(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    findings: Findings,
) -> Result<Option<Report>, String> {
    let vfs = context.virtual_file_system;
    let Some(list) = &findings.list else {
        return Ok(None);
    };
    // A person stopped the check, so its result is not complete.
    if context.task_manager.termination_requested(task) {
        return Ok(None);
    }
    let Some(bytes) = repository::read_file(vfs, task, DESTINATION, MAX_MANIFEST_BYTES).await?
    else {
        return Ok(None);
    };
    // The error must not contain the credential.
    let destination = decode_fleet_report_destination(&bytes)
        .map_err(|_| format!("{DESTINATION} is damaged; write it again or remove it"))?;
    drop(bytes);
    // One connection can take 15 seconds, and this server did not answer now.
    if let Err(problem) = list
        && http::is_connection_failure_to(&destination.address, problem)
    {
        return Ok(None);
    }
    let text = encode(context, task, &findings).await?;
    let [a, b, c, d, ..] = sha256(text.as_bytes())?;
    let digest = u32::from_le_bytes([a, b, c, d]) | 1;
    let minute = (context.time_manager.uptime().as_secs() / 60) as u32;
    Ok(Last::load().next(digest, minute).map(|next| Report {
        address: destination.address,
        credential: destination.credential,
        text,
        next,
    }))
}

/// Compare the saved list with the installed packages.
async fn encode(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    findings: &Findings,
) -> Result<String, String> {
    let vfs = context.virtual_file_system;
    let invalid = |_| "invalid value".to_string();
    let configuration = super::configuration(vfs, task)
        .await?
        .ok_or(super::NO_FLEET)?;
    let problem = findings.list.as_ref().and_then(|list| list.as_ref().err());
    // Without a saved list, the file is empty and its verification fails.
    let file = repository::read_file(vfs, task, LIST, MAX_LIST_FILE_BYTES).await;
    let file = file.ok().flatten().unwrap_or_default();
    let list = match super::verify_saved(&configuration, &file) {
        Ok(list) => Some(list),
        Err(_) if problem.is_some() => None,
        Err(problem) => return Err(problem),
    };
    // The document comes after the signature.
    let signature = file.first().and_then(|suite| {
        let suite = Suite::from_byte(*suite).ok()?;
        suite.signature_bytes().ok()
    });
    let digest = sha256(&file[signature.unwrap_or_default().min(file.len())..])?;
    drop(file);
    let version = install::running_xila_version().to_string();
    let mut encoder = FleetReportEncoder::new(
        &configuration.fleet,
        &configuration.group,
        install::RUNNING_TARGET,
        &version,
        list.as_ref().map(|list| SavedFleetList {
            key_generation: list.key_generation,
            version: list.version,
            sha256: &digest,
        }),
    )
    .map_err(invalid)?;
    let mut result = FleetReportResult::Complete;
    // Without a new list, the check compared nothing.
    if let Some(list) = list.as_ref().filter(|_| problem.is_none()) {
        let packages = list
            .packages()
            .map(|package| (&package.name, Some(package)));
        let removals = list.remove.iter().map(|name| (name, None));
        for (name, package) in packages.chain(removals) {
            let origin = repository::origin(vfs, task, name)
                .await
                .unwrap_or_default();
            let other = if let Some(package) = package {
                if origin
                    .as_ref()
                    .is_some_and(|origin| origin.archive_sha256 == package.archive_sha256)
                {
                    continue;
                }
                Reason::Failed
            } else {
                let mut storage = VirtualStorage::new(vfs, task);
                if !storage.exists(&LAYOUT.bundle(name)).await? {
                    continue;
                }
                Reason::RemovalPending
            };
            let failed = findings.failed.iter().find(|(failed, _)| failed == name);
            let reason = failed.map_or(other, |(_, reason)| *reason);
            let version = origin.as_ref().map_or("", |origin| &origin.version);
            encoder.difference(name, version, reason).map_err(invalid)?;
            result = FleetReportResult::Incomplete;
        }
    }
    #[cfg(feature = "package-services")]
    if result == FleetReportResult::Complete && super::RESTART_NEEDED.load(Relaxed) {
        result = FleetReportResult::RestartNeeded;
    }
    if let Some(problem) = problem {
        result = if contains(problem, REJECTED.as_bytes()) {
            FleetReportResult::ListRefused
        } else if reason(problem) == Reason::DownloadFailed {
            FleetReportResult::ListUnavailable
        } else {
            FleetReportResult::Failed
        };
    }
    encoder.finish(result).map_err(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_sent_after_a_change_and_each_day() {
        let delivered = |last: Last| Last {
            attempts: 0,
            ..last
        };
        let first = delivered(Last::default().next(1, 3).unwrap());
        assert_eq!(first.next(1, 3 + INTERVAL - 1), None);
        assert!(first.next(1, 3 + INTERVAL).is_some());
        assert!(first.next(3, 4).is_some());
    }

    #[test]
    fn a_failed_report_is_sent_three_times_each_day() {
        let mut last = Last::default();
        for minute in 0..3 {
            last = last.next(1, minute).unwrap();
        }
        assert_eq!(last.next(1, 3), None);
        assert_eq!(last.next(1, INTERVAL - 1), None);
        // The next interval and a changed report start again.
        assert_eq!(last.next(1, INTERVAL).unwrap().attempts, 1);
        assert_eq!(last.next(3, 3).unwrap().attempts, 1);
    }

    /// The installer writes its messages with the constants of the table.
    #[test]
    fn each_part_selects_its_reason() {
        for (expected, parts) in PROBLEMS {
            for part in *parts {
                let problem = format!("com.example.a:{part}text");
                assert_eq!(reason(&problem), *expected, "{part}");
            }
        }
        assert_eq!(reason(""), Reason::Failed);
    }

    /// The owner of a fleet compares the words of devices with different versions.
    #[test]
    fn each_refusal_keeps_its_word() {
        use crate::repository::rejected;
        use xila_package_manager::trust;
        for (word, problem) in [
            (Reason::Incompatible, install::NOT_WASI),
            (Reason::Incompatible, concat!(text!(targets), "a")),
            (Reason::Incompatible, concat!(text!(requires), "0.2")),
            #[cfg(not(feature = "package-services"))]
            (Reason::ServicesRefused, install::HAS_SERVICES),
            (Reason::Failed, install::CAPABILITIES_REFUSED),
            (
                Reason::Failed,
                "a: root.json not supported: it has format 4",
            ),
            (
                Reason::Failed,
                "a: index.json not supported: it has format 4",
            ),
            (Reason::Failed, concat!("a: ", text!(registry_file), "b")),
            (Reason::VerificationFailed, install::PACKAGE_MISMATCH),
            (Reason::VerificationFailed, install::ARCHIVE_MISMATCH),
            (Reason::VerificationFailed, transaction::OTHER_ARCHIVE),
            (
                Reason::VerificationFailed,
                &install::refused(trust::Error::UnsupportedSuite),
            ),
            (
                Reason::VerificationFailed,
                &rejected("a", "root.json", trust::Error::UnsupportedSuite),
            ),
            (
                Reason::DownloadFailed,
                concat!("a: b not supported: ", text!(too_large), "65 bytes"),
            ),
        ] {
            assert_eq!(reason(problem), word, "{problem}");
        }
    }

    #[test]
    fn each_library_error_has_its_reason() {
        use crate::repository::{refused, rejected};
        use xila_package_manager::{installation::Error, installation::Mode, trust};
        let key = Error::PackageKey(trust::Error::Unauthorized);
        let withdrawn = rejected("a", "a.b", trust::Error::Withdrawn);
        for (problem, word) in [
            // The text of the registry does not change the word.
            (withdrawn + ": connection to a", Reason::NotListed),
            (
                refused("cannot upgrade", key, Mode::Upgrade),
                Reason::KeyRefused,
            ),
            (
                refused("a", Error::Storage("no space".into()), Mode::Install),
                Reason::StorageFailed,
            ),
            (
                rejected("a", "index.json", trust::Error::InvalidSignature),
                Reason::VerificationFailed,
            ),
        ] {
            assert_eq!(reason(&problem), word, "{problem}");
        }
    }
}
