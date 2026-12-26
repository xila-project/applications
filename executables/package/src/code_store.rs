//! The images of installed programs in the code store of the board. See decision 0077.
#[cfg(not(any(
    feature = "prepare-webassembly-with-wamr",
    feature = "stored-native-programs"
)))]
compile_error!("`code-store` alone retires each image: enable one of the features that use it");
#[cfg(feature = "stored-native-programs")]
mod native;
#[cfg(feature = "prepare-webassembly-with-wamr")]
mod webassembly;

use crate::transaction::{self, JOURNAL, VirtualStorage};
use alloc::{format, string::String};
#[cfg(all(test, feature = "stored-native-programs"))]
pub use native::STEPS_TO_FAILURE;
#[cfg(feature = "stored-native-programs")]
pub(crate) use native::{Programs, is_program};
#[cfg(feature = "prepare-webassembly-with-wamr")]
pub use webassembly::{Image, Limits};
use xila::{
    code_store::{Digest, Error, Store},
    task::TaskIdentifier,
    virtual_file_system::VirtualFileSystem,
};
use xila_package_manager::installation::{RECORD_SUFFIX, Storage};

/// The size of an extent is a multiple of this, and a write erases at most this.
const BLOCK: usize = 4096;
/// Suite 1 of the store: SHA-256.
const SUITE: u8 = 1;

/// The store of the board, on the thread that owns it, and the images that the
/// WebAssembly runner can use. The index of these images starts empty. The installer must
/// be the only writer of the store.
pub trait ImageIndex {
    /// `None` when the store did not open. A WebAssembly program then runs from its file.
    fn store(&self) -> Option<&'static Store<'static>>;
    /// Forget each image.
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn clear(&self);
    /// Add one image. A board can ignore it: the program then runs from its file.
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn select(&self, image: Image<'_>);
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    fn limits(&self) -> Limits {
        Limits::DEFAULT
    }
}

struct Images {
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    storage: VirtualStorage,
    store: &'static Store<'static>,
}

/// Retire the images that no installed package uses. Then prepare the missing WebAssembly
/// modules and rebuild their index. A failure is not an error of the command: the next one
/// tries again.
pub(crate) async fn reconcile(
    vfs: &'static VirtualFileSystem,
    task: TaskIdentifier,
    index: &dyn ImageIndex,
) -> Option<()> {
    // Another package operation reconciles when it ends.
    let _lock = transaction::lock().ok()?;
    let mut storage = VirtualStorage::new(vfs, task);
    // Until the journal closes, the origin does not select one version.
    for path in [JOURNAL, &format!("{JOURNAL}{RECORD_SUFFIX}")] {
        if storage.exists(path).await.ok()? {
            return None;
        }
    }
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    index.clear();
    let mut images = Images {
        vfs,
        task,
        storage,
        store: index.store()?,
    };
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    let claims = images.claims().await?;
    #[cfg(feature = "stored-native-programs")]
    let records = images.records().await;
    #[cfg(not(feature = "stored-native-programs"))]
    let records: Result<[(u32, Digest); 0], String> = Ok([]);
    let retired = match records {
        Ok(records) => images
            .retire_others(|image| {
                #[cfg(feature = "prepare-webassembly-with-wamr")]
                if claims.contains(image) {
                    return true;
                }
                records.contains(image)
            })
            .await
            .map_err(text),
        // One record that cannot be read can name each image, so nothing retires. The only
        // copy of a native program is in the store.
        Err(error) => Err(error),
    };
    if let Err(error) = &retired {
        xila::log::warning!("The code store keeps unused images: {error}");
    }
    #[cfg(feature = "prepare-webassembly-with-wamr")]
    images.prepare(index, &claims, retired.is_ok()).await?;
    Some(())
}

impl Images {
    /// Retire each image that is not in use. The installer is the only writer of the
    /// store, so no other owner can need it.
    async fn retire_others(&self, is_used: impl Fn(&(u32, Digest)) -> bool) -> Result<(), Error> {
        let mut generation = 0;
        while let Some(image) = self.store.next_active(generation)? {
            generation = image.0;
            if !is_used(&image) {
                self.store.retire(image.0, image.1)?;
                xila::task::yield_now().await;
            }
        }
        Ok(())
    }
}

fn text(error: impl core::fmt::Debug) -> String {
    format!("{error:?}")
}
