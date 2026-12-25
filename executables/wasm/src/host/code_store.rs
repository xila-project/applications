//! Read a generation selected by the installed manifest (Applications #489).

use core::slice;
use xila::code_store::{Check, Digest, Lease, Store};

/// Look up the original digest in the sealed package index. Return
/// `None` if the package has no stored copy or the store is unavailable.
pub type CodeStoreLookup = fn(Digest) -> Option<CodeStoreEntry>;

/// A trusted installation record. The manifest identifies the original.
/// The store checks the prepared bytes before the interpreter reads them.
pub struct CodeStoreEntry {
    store: &'static Store<'static>,
    generation: u32,
    original: Digest,
    prepared: Digest,
    format: u32,
}

impl CodeStoreEntry {
    /// WAMR classic with wide untyped drop and select instructions.
    pub const FORMAT: u32 = 1;

    /// Select a generation on the thread that owns the store. Read both
    /// digests and the format from the protected installation record.
    /// Never get the expected digest from the stored bytes themselves.
    ///
    /// # Safety
    ///
    /// The backend must keep the entire data mapping returned by
    /// `Backend::mapped` readable and immutable while the generation has
    /// a lease. No backend operation may form an exclusive reference to
    /// that range during the lease. The data address must stay stable
    /// between successive acquisitions on the owner thread. A window that can
    /// disappear during programming requires exclusive flash access.
    pub unsafe fn new(
        store: &'static Store<'static>,
        generation: u32,
        original: Digest,
        prepared: Digest,
        format: u32,
    ) -> Self {
        Self {
            store,
            generation,
            original,
            prepared,
            format,
        }
    }

    pub(super) fn acquire(self, expected: Digest, length: usize) -> Option<StoredModule> {
        if self.format != Self::FORMAT || self.original != expected {
            return None;
        }
        // inspect checks the complete digest and caches that check. Only
        // this thread can change the store. Do not yield or call board code
        // between inspection and acquisition of the long-lived lease.
        let address = self
            .store
            .inspect(self.generation, self.prepared, |bytes, _| bytes.as_ptr())
            .ok()?;
        let lease = self
            .store
            .acquire(self.generation, self.prepared, Check::FirstUse)
            .ok()?;
        if lease.length as usize != length || length > isize::MAX as usize {
            return None;
        }
        Some(StoredModule { address, lease })
    }
}

/// Without this line, a damaged image costs its size in RAM at each launch in silence.
#[cold]
pub(super) fn warn_refused(path: &str) {
    xila::log::warning!("The stored image of {path} is refused. Its file is used.");
}

/// A module pins its immutable extent until the interpreter unloads it.
pub struct StoredModule {
    address: *const u8,
    lease: Lease<'static>,
}

impl AsRef<[u8]> for StoredModule {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: CodeStoreEntry::new requires a stable data mapping.
        // inspect checked its length. The borrow cannot outlive the lease.
        unsafe { slice::from_raw_parts(self.address, self.lease.length as usize) }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use alloc::{boxed::Box, vec, vec::Vec};
    use core::num::NonZeroU32;
    use verification::Sha256Verifier;
    use wamr_rust_sdk::interpreter::{Call, Runtime};
    use xila::code_store::{Backend, Error, Layout, Result};

    const BLOCK: usize = 4096;

    // One extent. The test maps an immutable copy separate from the
    // journal, with an instruction address that cannot serve as a slice.
    struct Flash {
        storage: Vec<u8>,
        image: &'static [u8],
    }

    impl Backend for Flash {
        fn erase_size(&self) -> u32 {
            BLOCK as u32
        }

        fn program_size(&self) -> u32 {
            4
        }

        fn erase(&mut self, offset: u32) -> Result<()> {
            self.storage[offset as usize..][..BLOCK].fill(0xff);
            Ok(())
        }

        fn program(&mut self, offset: u32, bytes: &[u8]) -> Result<()> {
            self.storage[offset as usize..][..bytes.len()].copy_from_slice(bytes);
            Ok(())
        }

        fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<()> {
            bytes.copy_from_slice(&self.storage[offset as usize..][..bytes.len()]);
            Ok(())
        }

        fn mapped(&self, offset: u32, length: u32) -> Result<&[u8]> {
            assert_eq!(
                &self.storage[offset as usize..][..length as usize],
                self.image
            );
            Ok(self.image)
        }

        fn execution_address(&self, _: u32) -> Result<usize> {
            Ok(1)
        }
    }

    extern crate std;
    use xila::task;

    fn digest(bytes: &[u8]) -> Digest {
        let mut hash = Sha256Verifier::new();
        hash.update(bytes).unwrap();
        Digest::decode(1, &hash.finalize().unwrap()).unwrap()
    }

    fn activate(image: &'static [u8]) -> (&'static Store<'static>, u32) {
        let length = image.len() as u32;
        let prepared = digest(image);
        let flash = Box::leak(Box::new(Flash {
            storage: vec![0xff; BLOCK * 3],
            image,
        }));
        let store: &'static Store<'static> = Box::leak(Box::new(
            Store::open(
                flash,
                Layout {
                    identifier: 1,
                    start: 0,
                    end: 3 * BLOCK as u32,
                },
            )
            .unwrap(),
        ));
        let mut writer = store.reserve(length).unwrap();
        writer.write(image).unwrap();
        let generation = writer.verify(prepared).unwrap().activate().unwrap();
        (store, generation)
    }

    #[task::test]
    async fn rejected_mapping_retries_the_verified_file_once() {
        use alloc::format;
        use manifest::{FORMAT_VERSION, MANIFEST_PATH, Manifest, ManifestFile, XilaVersion};
        use portable_atomic::{AtomicUsize, Ordering};
        use portable_atomic_util::Arc;
        use xila::{
            file_system::{Path, Permissions},
            virtual_file_system::{Directory, File},
        };

        static LOOKUPS: AtomicUsize = AtomicUsize::new(0);
        const BUNDLE: &str = "/applications/bundles/example.xila.retry";
        const FILE: &str = "executables/retry.wasm";
        fn standard_binary() -> Vec<u8> {
            wat::parse_str(r#"(module (func (export "_start") (drop (i64.const 1))))"#).unwrap()
        }
        fn lookup(original: Digest) -> Option<CodeStoreEntry> {
            assert_eq!(LOOKUPS.fetch_add(1, Ordering::Relaxed), 0);
            // The mapping has the right digest but an unprepared wide drop.
            let bytes = standard_binary().leak();
            let (store, generation) = activate(bytes);
            // SAFETY: Flash maps a separate immutable slice for the whole test.
            Some(unsafe {
                CodeStoreEntry::new(
                    store,
                    generation,
                    original,
                    digest(bytes),
                    CodeStoreEntry::FORMAT,
                )
            })
        }
        let standard = testing::initialize(false, false).await;
        let filesystem = standard.context.virtual_file_system;
        let task = standard
            .context
            .task_manager
            .get_current_task_identifier()
            .await;
        let binary = standard_binary();
        let mut hash = Sha256Verifier::new();
        hash.update(&binary).unwrap();
        let manifest = manifest::encode(&Manifest {
            schema: None,
            format_version: FORMAT_VERSION,
            name: "example.xila.retry".into(),
            version: "1.0.0".into(),
            target: "wasm32-wasip1".into(),
            xila_version: XilaVersion::new(0, 1),
            capabilities: vec![],
            metadata: None,
            files: vec![ManifestFile {
                path: FILE.into(),
                size: binary.len() as u64,
                sha256: hash
                    .finalize()
                    .unwrap()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            }],
        })
        .unwrap();
        for path in [
            "/applications",
            "/applications/bundles",
            BUNDLE,
            &format!("{BUNDLE}/.xila"),
            &format!("{BUNDLE}/executables"),
        ] {
            match Directory::create(filesystem, task, Path::new(path)).await {
                Ok(()) | Err(xila::io_error::Kind::AlreadyExists) => {}
                Err(error) => panic!("{error:?}"),
            }
        }
        for (file, bytes) in [
            (FILE, binary.as_slice()),
            (MANIFEST_PATH, manifest.as_bytes()),
        ] {
            let path = format!("{BUNDLE}/{file}");
            File::write_to_path(filesystem, task, path.as_str(), bytes)
                .await
                .unwrap();
            filesystem
                .set_permissions(
                    task,
                    Path::new(&path),
                    Permissions::from_octal(0o444).unwrap(),
                )
                .await
                .unwrap();
        }
        let engine = crate::WamrEngine {
            code_store: Some(lookup),
            ..crate::WamrEngine::DEFAULT
        };
        crate::WasmExecutable::new(engine)
            .execute(
                standard,
                vec![format!("{BUNDLE}/{FILE}")],
                Arc::new(crate::ExecutionControl::new()),
            )
            .await
            .unwrap();
        assert_eq!(LOOKUPS.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn retired_image_stays_mapped_until_the_last_instance_stops() {
        let runtime = Runtime::<()>::new(&[]).unwrap();
        let image = wat::parse_str(r#"(module (func (export "_start") (drop (i64.const 1))))"#)
            .unwrap()
            .leak();
        let original = digest(image);
        runtime.prepare_binary(image).unwrap();
        let prepared = digest(image);
        assert_ne!(original, prepared);
        let length = image.len() as u32;
        let (store, generation) = activate(image);
        // SAFETY: Flash maps a separate immutable slice for the whole test.
        let entry = |digest, format| unsafe {
            CodeStoreEntry::new(store, generation, original, digest, format)
        };
        let current = || entry(prepared, CodeStoreEntry::FORMAT);
        assert!(current().acquire(original, image.len() + 1).is_none());
        assert!(current().acquire(prepared, image.len()).is_none());
        assert!(
            entry(original, CodeStoreEntry::FORMAT)
                .acquire(original, image.len())
                .is_none()
        );
        assert!(entry(prepared, 0).acquire(original, image.len()).is_none());
        let stored = current().acquire(original, image.len()).unwrap();
        assert_eq!(stored.as_ref().as_ptr(), image.as_ptr());
        let module = runtime.load_read_only(stored.as_ref()).unwrap();
        let mut instance = module
            .instantiate((), NonZeroU32::new(12288).unwrap(), 0)
            .unwrap();
        store.retire(generation, prepared).unwrap();
        assert!(current().acquire(original, image.len()).is_none());
        assert!(matches!(store.reserve(length), Err(Error::Full)));
        assert_eq!(
            instance
                .call(c"_start", NonZeroU32::new(100).unwrap())
                .unwrap(),
            Call::Complete
        );
        drop(instance);
        drop(module);
        drop(stored);
        assert!(store.reserve(length).is_ok());
    }
}
