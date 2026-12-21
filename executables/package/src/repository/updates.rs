//! Upgrade each installed package from the repository in its recorded origin.
//!
//! The registry declares no dependencies yet, so each package is checked on
//! its own. The planner of package_manager adds 18 KB of flash. It becomes
//! useful with the dependencies of applications#455.

use alloc::{format, string::String};
use xila::{task::TaskIdentifier, virtual_file_system::VirtualFileSystem};
use xila_package_manager::installation::Mode;

use super::{
    Match, Metadata, Persist, apply, check_upgrade, find, load, origin, rotation_records,
    signed_rotations,
};
use crate::transaction::Session;

pub enum Status {
    /// Installed from a local archive, or seeded without an origin.
    NoRepository,
    Current,
    Available(String),
    Upgraded(String),
}

/// Check one installed package. With a session, also apply its upgrade.
///
/// `cached` keeps the authenticated index of the previous package, so that
/// packages from one repository share one download of its metadata.
pub async fn update(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    name: &str,
    session: Option<&mut Session>,
    cached: &mut Option<Match>,
) -> Result<Status, String> {
    let Some(installed) = origin(vfs, task, name).await? else {
        return Ok(Status::NoRepository);
    };
    let Some(repository) = installed.repository.as_deref() else {
        return Ok(Status::NoRepository);
    };
    // Drop the index of another repository before the next one is fetched.
    let previous = cached
        .take()
        .filter(|previous| previous.repository.name == repository);
    let (metadata, persist) = match previous {
        Some(found) => (Metadata::Reuse(found), Persist::ReadOnly),
        None => (
            Metadata::Fetch(load(vfs, task, repository).await?),
            if session.is_some() {
                Persist::Save
            } else {
                Persist::ReadOnly
            },
        ),
    };
    let found = find(vfs, task, metadata, name, None, persist).await?;
    let found =
        &*cached.insert(found.ok_or_else(|| format!("no compatible version in {repository}"))?);
    if found.entry.version == installed.version {
        return Ok(Status::Current);
    }
    let Some(session) = session else {
        let records = rotation_records(vfs, task, found, Some(&installed)).await?;
        check_upgrade(found, Some(&installed), &signed_rotations(&records))?;
        return Ok(Status::Available(format!(
            "{name}\t{}\t{}\t{repository}",
            installed.version, found.entry.version
        )));
    };
    let upgraded = apply(
        session,
        vfs,
        task,
        found,
        Some(&installed),
        None,
        Mode::Upgrade,
    )
    .await?;
    Ok(Status::Upgraded(crate::describe(&upgraded)))
}
