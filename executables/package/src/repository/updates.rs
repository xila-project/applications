//! Upgrade each installed package from the repository in its recorded origin.
//!
//! The registry declares no dependencies yet, so each package is checked on
//! its own. The planner of package_manager adds 18 KB of flash. It becomes
//! useful with the dependencies of applications#455.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use xila::{executable::ExecutableContext, task::TaskIdentifier};
use xila_package_manager::installation::Mode;
use xila_package_manifest::SemanticVersion;

use super::{Match, Metadata, Persist, apply, find, load, origin, rotation_records, synchronize};
use crate::{http, install, transaction::Session};

pub enum Status {
    /// Installed from a local archive, or seeded without an origin.
    NoRepository,
    Current,
    /// The repository offers no release that can replace the installed one.
    Kept(String),
    Available(String),
    Upgraded(String),
}

/// What one command keeps about the repositories between two packages.
#[derive(Default)]
pub struct Repositories {
    /// The authenticated index of the previous package. Consecutive packages
    /// from one repository share it.
    cached: Option<Match>,
    /// The repositories with a failed connection. A device can wait 15 seconds
    /// for each request, so the command does not contact them again.
    unreachable: Vec<String>,
}

impl Repositories {
    /// Check one installed package. With a session, also apply its upgrade.
    pub async fn update(
        &mut self,
        context: &'static ExecutableContext,
        task: TaskIdentifier,
        name: &str,
        session: Option<&mut Session>,
    ) -> Result<Status, String> {
        let vfs = context.virtual_file_system;
        let Some(installed) = origin(vfs, task, name).await? else {
            return Ok(Status::NoRepository);
        };
        let Some(repository) = installed.repository.as_deref() else {
            return Ok(Status::NoRepository);
        };
        if self.unreachable.iter().any(|name| name == repository) {
            return Err(format!(
                "not checked, an earlier connection to {repository} failed"
            ));
        }
        // Drop the index of another repository before the next one is fetched.
        let previous = self
            .cached
            .take()
            .filter(|previous| previous.repository.name == repository);
        let metadata = match previous {
            Some(found) => Metadata::Authenticated(found.repository, found.trusted, found.index),
            None => {
                let state = load(vfs, task, repository).await?;
                let persist = if session.is_some() {
                    Persist::Save
                } else {
                    Persist::ReadOnly
                };
                // Only the root and the index show that a repository is
                // unreachable. Another file can redirect to another server.
                let (state, trusted, index) = match synchronize(context, task, state, persist).await
                {
                    Ok(synchronized) => synchronized,
                    Err(problem) => {
                        if http::is_connection_failure(&problem) {
                            self.unreachable.push(repository.to_string());
                        }
                        return Err(problem);
                    }
                };
                Metadata::Authenticated(state.repository, trusted, index)
            }
        };
        let Some(found) = find(context, task, metadata, name, None, Persist::ReadOnly).await?
        else {
            return Ok(kept(name, repository, &installed.version));
        };
        let found = &*self.cached.insert(found);
        if found.entry.version == installed.version {
            return Ok(Status::Current);
        }
        if SemanticVersion::parse(&found.entry.version)
            <= SemanticVersion::parse(&installed.version)
        {
            return Ok(kept(name, repository, &installed.version));
        }
        let records = rotation_records(vfs, task, found, Some(&installed), Mode::Upgrade).await?;
        let Some(session) = session else {
            return Ok(Status::Available(format!(
                "{name}\t{}\t{}\t{repository}",
                installed.version, found.entry.version
            )));
        };
        // A lost archive connection does not count: another server can hold
        // the archives, and the next download can succeed.
        let upgraded = apply(session, vfs, task, found, &records, None, Mode::Upgrade).await?;
        Ok(Status::Upgraded(crate::describe(&upgraded)))
    }
}

/// Why [`count_upgrades`] has no count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckError {
    /// A connection to a repository failed.
    NoConnection,
    /// Another problem, such as a damaged record or a clock that is not set.
    Failed,
}

/// Count the installed packages with an upgrade, with the checks of `package
/// list --upgradable`. It saves nothing and takes no lock. A drop of the future
/// stops its requests.
///
/// A count above zero can be less than the real number when the check of
/// another package fails.
pub async fn count_upgrades(context: &'static ExecutableContext) -> Result<usize, CheckError> {
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let names = install::list(vfs, task)
        .await
        .map_err(|_| CheckError::Failed)?;
    let mut repositories = Repositories::default();
    let mut count = 0;
    let mut failure = None;
    for name in names {
        match repositories.update(context, task, &name, None).await {
            Ok(Status::Available(_)) => count += 1,
            Ok(_) => {}
            Err(problem) if http::is_connection_failure(&problem) => {
                failure = Some(CheckError::NoConnection);
            }
            Err(_) => {
                failure.get_or_insert(CheckError::Failed);
            }
        }
    }
    match failure {
        Some(failure) if count == 0 => Err(failure),
        _ => Ok(count),
    }
}

fn kept(name: &str, repository: &str, version: &str) -> Status {
    Status::Kept(format!(
        "{name}: {repository} offers no newer compatible release, {version} stays installed"
    ))
}
