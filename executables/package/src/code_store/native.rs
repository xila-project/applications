//! The images of installed native programs. The record in the bundle is their only owner.
use super::Images;
use crate::{install, transaction::LAYOUT};
use alloc::{format, string::String, vec::Vec};
use xila::{
    code_store::Digest,
    file_system::{Kind, Path, Permission},
    native_loader::StoredRecord,
};
use xila_package_manager::installation::Storage;
use xila_package_manifest::EXECUTABLES_DIRECTORY;

/// The generation and the stored digest that the record of a native program names.
type Record = (u32, Digest);

impl Images {
    /// The records of the installed native programs. An error is a failed read or a
    /// failed allocation, and not a record with wrong contents.
    ///
    /// The execute permission shows a native program: the installer gives it to no other
    /// file, and the launch needs it. This does not depend on the manifest.
    pub(super) async fn records(&mut self) -> Result<Vec<Record>, String> {
        let mut records = Vec::new();
        for package in step(install::list(self.vfs, self.task).await)? {
            let directory = format!("{}/{EXECUTABLES_DIRECTORY}", LAYOUT.bundle(&package));
            // A bundle of the system image can have no programs.
            if !step(self.storage.exists(&directory).await)? {
                continue;
            }
            for name in step(self.storage.list(&directory).await)? {
                let path = format!("{directory}/{name}");
                let statistics = self
                    .vfs
                    .get_link_statistics_for_task(self.task, &Path::from_str(&path))
                    .await
                    .map_err(|error| format!("{path}: {error:?}"));
                let statistics = step(statistics)?;
                let mode = statistics.permissions.get_user();
                // Another size is an ELF file or a module, and not a failed read.
                if statistics.kind != Kind::File
                    || statistics.size != StoredRecord::SIZE as u64
                    || !mode.contains(Permission::Execute)
                {
                    continue;
                }
                let bytes = step(self.storage.read(&path, StoredRecord::SIZE).await)?;
                let bytes = bytes.ok_or_else(|| format!("{path} disappeared"))?;
                if !bytes.starts_with(&StoredRecord::MAGIC) {
                    continue;
                }
                let record = bytes.as_slice().try_into().map(StoredRecord::decode);
                if let Ok(Ok(record)) = record {
                    let space = records.try_reserve(1);
                    step(space.map_err(|_| "no memory for the records".into()))?;
                    records.push((record.generation, record.digest));
                } else {
                    xila::log::warning!("{package}: {name} is damaged. Install the package again");
                }
            }
            xila::task::yield_now().await;
        }
        Ok(records)
    }
}

/// The results in [`Images::records`] before the one that fails, for the tests.
#[cfg(test)]
pub static STEPS_TO_FAILURE: portable_atomic::AtomicUsize =
    portable_atomic::AtomicUsize::new(usize::MAX);

/// The result of a read or of an allocation, or a failure that a test injects.
fn step<T>(result: Result<T, String>) -> Result<T, String> {
    #[cfg(test)]
    if STEPS_TO_FAILURE.fetch_sub(1, portable_atomic::Ordering::Relaxed) == 0 {
        return Err("injected failure".into());
    }
    result
}
