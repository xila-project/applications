//! The task that repeats `package fleet apply`.
//!
//! The firmware starts it one time. The task first repairs a package operation
//! that a power cut stopped. Then it does nothing until the device is in a
//! fleet, and it needs no person. It is not a packaged service: a
//! service that stops the board must not stop the only way to correct it.

use alloc::{boxed::Box, format, string::String};
use core::{future::poll_fn, pin::pin, task::Poll, time::Duration};
#[cfg(feature = "package-services")]
use xila::lifecycle::{self, Action};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::AccessFlags,
    task::{self, JoinHandle, Manager, TaskIdentifier},
    virtual_file_system::File,
};
use xila_package_manager::installation::Storage;

#[cfg(feature = "fleet-report")]
use super::report::{Findings, prepare, send};
use super::{CONFIGURATION, Check, check};
#[cfg(feature = "code-store")]
use crate::{code_store, transaction::Session};
use crate::{
    http,
    transaction::{self, VirtualStorage},
};
#[cfg(feature = "code-store")]
use xila::virtual_file_system::VirtualFileSystem;

/// The task counts in this unit.
const UNIT: Duration = Duration::from_secs(1);
const INTERVAL: u32 = 60 * 60;
const DAY: u64 = 24 * 60 * 60;
/// A power cut starts all the devices of a building at the same time.
const MAXIMUM_FIRST_DELAY: u32 = 5 * 60;
/// The delay after a first failed connection. Each next one doubles it.
const FIRST_RETRY: u32 = 60;
/// The number of checks of one list with a refused archive before a pause of one day.
/// A full file system counts too.
const MAXIMUM_REFUSED_ARCHIVES: u8 = 3;

const INPUT: &str = "/devices/standard_io/null";
const OUTPUT: &str = "/devices/standard_io/output";
const ERROR: &str = "/devices/standard_io/error";
const RANDOM: &str = "/devices/random/source";

/// Start the checks in a child task of `parent`, which must run as root. A
/// termination signal stops the task between two packages.
///
/// Call it one time, after the root file system is mounted. The shutdown must
/// stop this task before it commits the storage. With `code-store`, call it on the
/// thread that owns the store, after `package recover` ended.
pub async fn start(
    context: &'static ExecutableContext,
    parent: TaskIdentifier,
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) -> task::Result<JoinHandle<()>> {
    let (handle, _) = context
        .task_manager
        .spawn(parent, "Fleet", None, async move |task| {
            run(
                context,
                task,
                UNIT,
                #[cfg(feature = "code-store")]
                index,
            )
            .await
        })
        .await?;
    Ok(handle)
}

/// Repeat the check from `task`, the current task, until a termination signal.
pub(crate) async fn run(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    unit: Duration,
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) {
    Box::pin(repair(
        context,
        task,
        #[cfg(feature = "code-store")]
        index,
    ))
    .await;
    let mut schedule = Schedule::default();
    let mut delay = random(context, task).await % (MAXIMUM_FIRST_DELAY + 1);
    while !stopped(context, task, unit * delay).await {
        schedule.elapsed += u64::from(delay);
        // The future of a check is large. It is on the heap only while it runs.
        let result = Box::pin(run_check(
            context,
            task,
            schedule.paused_list(),
            #[cfg(feature = "code-store")]
            index,
        ))
        .await;
        delay = schedule.next(&result);
        delay += random(context, task).await % (delay / 10 + 1);
    }
}

/// Finish or undo the package operation that a power cut stopped. This does not
/// examine the installed files. The device can be in no fleet and have no
/// network. If another package command holds the lock, that command did the repair.
pub(crate) async fn repair(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) {
    let vfs = context.virtual_file_system;
    let session = match transaction::begin(vfs, task).await {
        Ok(session) => session,
        Err(problem) => {
            xila::log::warning!("{problem}");
            return;
        }
    };
    #[cfg(feature = "package-services")]
    for line in &session.report {
        xila::log::warning!("{line}");
    }
    if let Some(line) = transaction::describe(&session.recovery) {
        xila::log::warning!("{line}");
    }
    #[cfg(feature = "code-store")]
    reconcile(vfs, task, session, index).await;
}

/// Close the session, then retire and prepare images if a package changed.
#[cfg(feature = "code-store")]
async fn reconcile(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    session: Session,
    index: &'static dyn code_store::ImageIndex,
) {
    let is_necessary = session.needs_reconciliation();
    // `code_store::reconcile` takes the package lock itself.
    drop(session);
    if is_necessary {
        let _ = code_store::reconcile(vfs, task, index).await;
    }
}

/// Request the restart that a service needs, if `fleet.json` permits it. The
/// reason can be an earlier check, a recovery or `package fleet apply`. It stays
/// until the device restarts, so a request that fails is repeated.
#[cfg(feature = "package-services")]
async fn restart(context: &'static ExecutableContext, task: TaskIdentifier) {
    if !super::RESTART_NEEDED.load(portable_atomic::Ordering::Relaxed)
        || context.task_manager.termination_requested(task)
    {
        return;
    }
    let vfs = context.virtual_file_system;
    let configuration = super::configuration(vfs, task).await;
    if !configuration.is_ok_and(|fleet| fleet.is_some_and(|fleet| fleet.restart)) {
        return;
    }
    if let Err(problem) = lifecycle::request(vfs, task, Action::Restart, 0).await {
        xila::log::warning!("Fleet: cannot restart the device: {problem}");
    }
}

/// Wait for `delay`. Return `true` early if the task must stop. A signal wakes
/// the task.
async fn stopped(context: &ExecutableContext, task: TaskIdentifier, delay: Duration) -> bool {
    let mut sleep = pin!(Manager::sleep(delay));
    poll_fn(|poll_context| {
        if context.task_manager.termination_requested(task) {
            Poll::Ready(true)
        } else {
            sleep.as_mut().poll(poll_context).map(|()| false)
        }
    })
    .await
}

/// A random number that only spreads the requests of the devices.
async fn random(context: &ExecutableContext, task: TaskIdentifier) -> u32 {
    let mut bytes = [0; 4];
    let vfs = context.virtual_file_system;
    if let Ok(mut file) = File::open(vfs, task, RANDOM, AccessFlags::Read.into()).await {
        let _ = file.read(&mut bytes).await;
        let _ = file.close(vfs).await;
    }
    u32::from_le_bytes(bytes)
}

/// Why a check did not end.
pub(crate) enum Failure {
    /// The network or another package command. Try again soon.
    Temporary,
    /// The same check fails again until the owner or a person acts.
    Refused,
}

/// Run one check, then what it makes necessary.
pub(crate) async fn run_check(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    paused: Option<(u32, u64)>,
    #[cfg(feature = "code-store")] index: &'static dyn code_store::ImageIndex,
) -> Result<Check, Failure> {
    let vfs = context.virtual_file_system;
    let configured = VirtualStorage::new(vfs, task).exists(CONFIGURATION).await;
    if !configured.unwrap_or(false) {
        return Ok(Check::default());
    }
    let report = |problem: &str| xila::log::warning!("Fleet: {problem}");
    let mut session = match transaction::begin(vfs, task).await {
        Ok(session) => session,
        Err(problem) => {
            report(&problem);
            #[cfg(feature = "fleet-report")]
            {
                let findings = Findings::stopped(&problem);
                send(context, task, prepare(context, task, findings).await).await;
            }
            return Err(Failure::Temporary);
        }
    };
    #[cfg(feature = "stored-native-programs")]
    {
        session.index = Some(index);
    }
    let result = match Standard::open(&INPUT, &OUTPUT, &ERROR, task, vfs, context).await {
        Ok(mut standard) => {
            let result = check(&mut standard, &mut session, paused).await;
            let _ = standard.close(vfs).await;
            result
        }
        Err(problem) => Err(format!("cannot open the standard streams: {problem}")),
    };
    #[cfg(feature = "fleet-report")]
    let message = prepare(context, task, core::mem::take(&mut session.findings)).await;
    #[cfg(feature = "code-store")]
    reconcile(vfs, task, session, index).await;
    #[cfg(not(feature = "code-store"))]
    drop(session);
    // Before the restart, whose signal ends the request.
    #[cfg(feature = "fleet-report")]
    send(context, task, message).await;
    // Also after an error: the check can fail after the change of a service.
    #[cfg(feature = "package-services")]
    restart(context, task).await;
    let check = result.map_err(|problem: String| {
        report(&problem);
        if http::is_connection_failure(&problem) {
            Failure::Temporary
        } else {
            Failure::Refused
        }
    })?;
    if check.failures != 0 {
        report(&format!("failed packages: {}", check.failures));
    }
    Ok(check)
}

/// What the task remembers between two checks. It is only in RAM.
#[derive(Default)]
struct Schedule {
    /// The time in units, without the duration of the checks.
    elapsed: u64,
    /// The number of consecutive failed connections.
    lost_connections: u8,
    /// The key generation and the version of the list with a refused archive.
    refused_list: (u32, u64),
    refused_archives: u8,
    /// The end of the pause of `refused_list`.
    pause_end: u64,
}

impl Schedule {
    /// The list whose packages must wait. A refused archive must not cause a
    /// download each hour.
    fn paused_list(&self) -> Option<(u32, u64)> {
        (self.refused_archives >= MAXIMUM_REFUSED_ARCHIVES && self.elapsed < self.pause_end)
            .then_some(self.refused_list)
    }

    /// The delay in units before the next check.
    fn next(&mut self, result: &Result<Check, Failure>) -> u32 {
        if let Ok(check) = result
            && !check.paused
        {
            let list = (check.generation, check.version);
            if list != self.refused_list || !check.refused_archive {
                self.refused_archives = 0;
            }
            if check.refused_archive {
                self.refused_list = list;
                self.refused_archives = self.refused_archives.saturating_add(1);
                self.pause_end = self.elapsed + DAY;
            }
        }
        let retry = match result {
            Ok(check) => check.lost_connection,
            Err(failure) => matches!(failure, Failure::Temporary),
        };
        if !retry {
            self.lost_connections = 0;
            return INTERVAL;
        }
        let delay = FIRST_RETRY << self.lost_connections.min(6);
        self.lost_connections = self.lost_connections.saturating_add(1);
        delay.min(INTERVAL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_connection_is_repeated_with_a_longer_delay() {
        let mut schedule = Schedule::default();
        let lost = Ok(Check {
            lost_connection: true,
            ..Check::default()
        });
        assert_eq!(schedule.next(&lost), 60);
        assert_eq!(schedule.next(&Err(Failure::Temporary)), 120);
        for delay in [240, 480, 960, 1920, 3600, 3600, 3600] {
            assert_eq!(schedule.next(&lost), delay);
        }
        assert_eq!(schedule.next(&Ok(Check::default())), INTERVAL);
        assert_eq!(schedule.next(&lost), 60);
        assert_eq!(schedule.next(&Err(Failure::Refused)), INTERVAL);
        assert_eq!(schedule.next(&lost), 60);
    }

    #[test]
    fn an_incorrect_archive_is_downloaded_three_times_then_each_day() {
        let mut schedule = Schedule::default();
        let refused = |generation, version| {
            Ok(Check {
                generation,
                version,
                failures: 1,
                refused_archive: true,
                ..Check::default()
            })
        };
        for _ in 0..3 {
            assert_eq!(schedule.paused_list(), None);
            assert_eq!(schedule.next(&refused(1, 4)), INTERVAL);
        }
        assert_eq!(schedule.paused_list(), Some((1, 4)));
        let paused = Check {
            generation: 1,
            version: 4,
            paused: true,
            ..Check::default()
        };
        schedule.next(&Ok(paused));
        assert_eq!(schedule.paused_list(), Some((1, 4)));
        // One download after a day, then the next pause.
        schedule.elapsed += DAY;
        assert_eq!(schedule.paused_list(), None);
        schedule.next(&refused(1, 4));
        assert_eq!(schedule.paused_list(), Some((1, 4)));
        // The next list starts again, also the same version of another key.
        schedule.next(&refused(1, 5));
        assert_eq!(schedule.paused_list(), None);
        for _ in 0..3 {
            schedule.next(&refused(1, 5));
        }
        assert_eq!(schedule.paused_list(), Some((1, 5)));
        schedule.next(&refused(2, 5));
        assert_eq!(schedule.paused_list(), None);
    }
}
