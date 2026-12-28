#![cfg(feature = "engine_wasmi")]
//! Load-time integrity of installed package executables (applications#30).

use core::{alloc::GlobalAlloc, ptr::NonNull};
use portable_atomic::{AtomicUsize, Ordering};
use std::alloc::System;
use xila::memory::{CapabilityFlags, Layout, ManagerTrait};

/// An allocator that refuses each allocation of one size. The tests run at
/// the same time, so the size must be one that no other test allocates.
struct RefusingMemoryManager {
    refused_size: AtomicUsize,
}

impl ManagerTrait for RefusingMemoryManager {
    unsafe fn allocate(&self, _: CapabilityFlags, layout: Layout) -> Option<NonNull<u8>> {
        if layout.size() == self.refused_size.load(Ordering::Relaxed) {
            return None;
        }
        // SAFETY: The caller gives a layout with a size.
        NonNull::new(unsafe { System.alloc(layout) })
    }

    unsafe fn deallocate(&self, pointer: NonNull<u8>, layout: Layout) {
        // SAFETY: The block came from `System` with this layout.
        unsafe { System.dealloc(pointer.as_ptr(), layout) };
    }

    fn get_used(&self) -> usize {
        0
    }

    fn get_free(&self) -> usize {
        isize::MAX as usize
    }
}

static MEMORY_MANAGER: RefusingMemoryManager = RefusingMemoryManager {
    refused_size: AtomicUsize::new(0),
};
xila::memory::instantiate_global_allocator!(&MEMORY_MANAGER);

use manifest::{FORMAT_VERSION, MANIFEST_PATH, Manifest, ManifestFile, XilaVersion};
use portable_atomic_util::Arc;
use verification::Sha256Verifier;
use wasm::integrity::{self, IntegrityError};
use xila::io_error::Kind;
use xila::task;
use xila::{
    executable::Standard,
    file_system::{PACKAGE_NAME_PREFIX, Path, Permissions},
    task::TaskIdentifier,
    virtual_file_system::{Directory, File, VirtualFileSystem},
};

const IDENTIFIER: &str = "example.xila.integrity";
const EXECUTABLE: &str = "executables/application.wasm";
const BUNDLE: &str = "/applications/bundles/example.xila.integrity";
const PATH: &str = "/applications/bundles/example.xila.integrity/executables/application.wasm";

fn guest() -> Vec<u8> {
    wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (func (export "_start") i32.const 0 call $exit))"#,
    )
    .unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    let mut hash = Sha256Verifier::new();
    hash.update(bytes).unwrap();
    hash.finalize()
        .unwrap()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn manifest_for(name: &str, path: &str, bytes: &[u8]) -> Vec<u8> {
    manifest::encode(&Manifest {
        schema: None,
        format_version: FORMAT_VERSION,
        name: name.into(),
        version: "1.0.0".into(),
        target: "wasm32-wasip1".into(),
        xila_version: XilaVersion::new(0, 1),
        capabilities: vec![],
        files: vec![ManifestFile {
            path: path.into(),
            size: bytes.len() as u64,
            sha256: sha256(bytes),
        }],
        metadata: None,
    })
    .unwrap()
    .into_bytes()
}

async fn create_directory(file_system: &VirtualFileSystem, task: TaskIdentifier, path: &str) {
    match Directory::create(file_system, task, Path::new(path)).await {
        Ok(()) | Err(Kind::AlreadyExists) => {}
        Err(error) => panic!("cannot create {path}: {error:?}"),
    }
}

/// Lay out a bundle as the installer publishes it, sealed read-only.
async fn install(
    file_system: &VirtualFileSystem,
    task: TaskIdentifier,
    manifest: Option<&[u8]>,
    executable: &[u8],
) {
    for directory in [
        "/applications",
        "/applications/bundles",
        BUNDLE,
        &format!("{BUNDLE}/.xila"),
        &format!("{BUNDLE}/executables"),
    ] {
        create_directory(file_system, task, directory).await;
    }
    let executable_path = format!("{BUNDLE}/{EXECUTABLE}");
    File::write_to_path(file_system, task, executable_path.as_str(), executable)
        .await
        .unwrap();
    let manifest_path = format!("{BUNDLE}/{MANIFEST_PATH}");
    if let Some(manifest) = manifest {
        File::write_to_path(file_system, task, manifest_path.as_str(), manifest)
            .await
            .unwrap();
        seal(file_system, task, &manifest_path, 0o444).await;
    }
    seal(file_system, task, &executable_path, 0o444).await;
}

async fn seal(file_system: &VirtualFileSystem, task: TaskIdentifier, path: &str, mode: u16) {
    file_system
        .set_permissions(
            task,
            Path::new(path),
            Permissions::from_octal(mode).unwrap(),
        )
        .await
        .unwrap();
}

/// Replace a sealed file's content as a privileged attacker would.
async fn overwrite(
    file_system: &VirtualFileSystem,
    task: TaskIdentifier,
    path: &str,
    bytes: &[u8],
) {
    seal(file_system, task, path, 0o644).await;
    File::write_to_path(file_system, task, path, bytes)
        .await
        .unwrap();
    seal(file_system, task, path, 0o444).await;
}

async fn run(standard: &Standard<'static>, arguments: &[&str]) -> Result<(), usize> {
    let future = wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT).execute(
        standard.duplicate().await.unwrap(),
        arguments
            .iter()
            .map(|argument| argument.to_string())
            .collect(),
        Arc::new(wasm::ExecutionControl::new()),
    );
    // The runner keeps this future as long as the guest.
    let size = size_of_val(&future);
    assert!(size <= 4352, "{size} bytes");
    future.await.map_err(|status| status.get())
}

async fn read(
    file_system: &VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<Vec<u8>, IntegrityError> {
    integrity::read_package_executable(file_system, task, IDENTIFIER, EXECUTABLE, usize::MAX, 0)
        .await
}

#[task::test]
async fn valid_package_executable_is_verified_and_runs() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    install(
        file_system,
        task,
        Some(&manifest_for(IDENTIFIER, EXECUTABLE, &binary)),
        &binary,
    )
    .await;

    assert_eq!(read(file_system, task).await.unwrap(), binary);
    assert_eq!(run(&standard, &[PATH]).await, Ok(()));
    // Developer mode never changes how an installed executable is treated.
    assert_eq!(run(&standard, &["--developer-mode", PATH]).await, Ok(()));
}

#[task::test]
async fn an_installed_manifest_with_an_added_member_is_accepted() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    let text = String::from_utf8(manifest_for(IDENTIFIER, EXECUTABLE, &binary)).unwrap();
    let manifest = text.replacen('{', r#"{"added":{"later":[1]},"#, 1);
    install(file_system, task, Some(manifest.as_bytes()), &binary).await;
    assert_eq!(run(&standard, &[PATH]).await, Ok(()));
}

#[task::test]
async fn package_executable_above_the_source_limit_is_refused_before_reading() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    install(
        file_system,
        task,
        Some(&manifest_for(IDENTIFIER, EXECUTABLE, &binary)),
        &binary,
    )
    .await;

    let limit = binary.len() - 1;
    assert_eq!(
        integrity::read_package_executable(file_system, task, IDENTIFIER, EXECUTABLE, limit, 0)
            .await,
        Err(IntegrityError::Limit(wasm::Limit::SourceSize {
            size: binary.len() as u64,
            maximum: limit,
        }))
    );
    assert_eq!(
        integrity::read_package_executable(
            file_system,
            task,
            IDENTIFIER,
            EXECUTABLE,
            binary.len(),
            0
        )
        .await
        .unwrap(),
        binary
    );
}

#[task::test]
async fn a_failed_manifest_allocation_is_reported() {
    const SIZE: usize = 40_001;
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    // The allocation fails before the runner reads the content.
    install(file_system, task, Some(&vec![b' '; SIZE]), &guest()).await;

    MEMORY_MANAGER.refused_size.store(SIZE, Ordering::Relaxed);
    let result = read(file_system, task).await;
    MEMORY_MANAGER.refused_size.store(0, Ordering::Relaxed);
    assert_eq!(
        result,
        Err(IntegrityError::Limit(wasm::Limit::OutOfMemory {
            bytes: SIZE
        }))
    );
}

#[task::test]
async fn older_formats_are_refused_until_the_bundle_is_replaced() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    let current = manifest_for(IDENTIFIER, EXECUTABLE, &binary);
    install(file_system, task, Some(&current), &binary).await;
    for older in [
        r#""format_version":2,"application":null"#,
        r#""format_version":3"#,
    ] {
        let legacy = std::str::from_utf8(&current)
            .unwrap()
            .replace(&format!(r#""format_version":{FORMAT_VERSION}"#), older);
        assert_ne!(current, legacy.as_bytes());
        overwrite(
            file_system,
            task,
            &format!("{BUNDLE}/{MANIFEST_PATH}"),
            legacy.as_bytes(),
        )
        .await;
        assert_eq!(
            read(file_system, task).await,
            Err(IntegrityError::InvalidManifest),
            "{older}"
        );
        assert_eq!(run(&standard, &[PATH]).await, Err(1), "{older}");
    }

    // Replace the manifest with the one that a reinstallation publishes.
    overwrite(
        file_system,
        task,
        &format!("{BUNDLE}/{MANIFEST_PATH}"),
        &current,
    )
    .await;
    assert_eq!(read(file_system, task).await.unwrap(), binary);
    assert_eq!(run(&standard, &[PATH]).await, Ok(()));
}

#[task::test]
async fn tampered_truncated_or_overlong_executables_are_refused() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    install(
        file_system,
        task,
        Some(&manifest_for(IDENTIFIER, EXECUTABLE, &binary)),
        &binary,
    )
    .await;

    let mut tampered = binary.clone();
    *tampered.last_mut().unwrap() ^= 0x01;
    let mut overlong = binary.clone();
    overlong.push(0);
    let truncated = &binary[..binary.len() - 1];
    for (bytes, expected) in [
        (tampered.as_slice(), IntegrityError::DigestMismatch),
        (overlong.as_slice(), IntegrityError::SizeMismatch),
        (truncated, IntegrityError::SizeMismatch),
        (&[][..], IntegrityError::SizeMismatch),
    ] {
        overwrite(file_system, task, PATH, bytes).await;
        assert_eq!(read(file_system, task).await, Err(expected));
        assert_eq!(run(&standard, &[PATH]).await, Err(1));
        assert_eq!(run(&standard, &["--developer-mode", PATH]).await, Err(1));
    }

    // Swapping in another valid module with a matching size still fails.
    let other = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (func (export "_start") i32.const 1 call $exit))"#,
    )
    .unwrap();
    assert_eq!(other.len(), binary.len());
    overwrite(file_system, task, PATH, &other).await;
    assert_eq!(
        read(file_system, task).await,
        Err(IntegrityError::DigestMismatch)
    );

    overwrite(file_system, task, PATH, &binary).await;
    assert_eq!(run(&standard, &[PATH]).await, Ok(()));
}

#[task::test]
async fn missing_invalid_or_mismatched_manifests_are_refused() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let binary = guest();
    install(file_system, task, None, &binary).await;

    assert_eq!(
        read(file_system, task).await,
        Err(IntegrityError::MissingManifest)
    );
    assert_eq!(run(&standard, &[PATH]).await, Err(1));
    assert_eq!(run(&standard, &["--developer-mode", PATH]).await, Err(1));

    let manifest_path = format!("{BUNDLE}/{MANIFEST_PATH}");
    let cases: [(Vec<u8>, IntegrityError); 3] = [
        (b"{".to_vec(), IntegrityError::InvalidManifest),
        (
            manifest_for("example.xila.other", EXECUTABLE, &binary),
            IntegrityError::PackageMismatch,
        ),
        (
            manifest_for(IDENTIFIER, "executables/other.wasm", &binary),
            IntegrityError::NotDeclared,
        ),
    ];
    for (manifest, expected) in cases {
        match File::write_to_path(file_system, task, manifest_path.as_str(), &manifest).await {
            Ok(()) => {}
            Err(_) => overwrite(file_system, task, &manifest_path, &manifest).await,
        }
        assert_eq!(read(file_system, task).await, Err(expected));
        assert_eq!(run(&standard, &[PATH]).await, Err(1));
    }

    // A manifest that a non-root user may rewrite is not authoritative.
    overwrite(
        file_system,
        task,
        &manifest_path,
        &manifest_for(IDENTIFIER, EXECUTABLE, &binary),
    )
    .await;
    assert_eq!(read(file_system, task).await.unwrap(), binary);
    seal(file_system, task, &manifest_path, 0o666).await;
    assert_eq!(
        read(file_system, task).await,
        Err(IntegrityError::Unprotected)
    );
    assert_eq!(run(&standard, &[PATH]).await, Err(1));
}

#[task::test]
async fn unmanaged_executables_require_developer_mode() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let path = "/temporary/development.wasm";
    File::write_to_path(file_system, task, path, &guest())
        .await
        .unwrap();

    assert_eq!(run(&standard, &[path]).await, Err(1));
    assert_eq!(run(&standard, &["--developer-mode", path]).await, Ok(()));

    // Aliases of installed paths and interrupted installations never run.
    for refused in [
        "/applications/bundles/./example.xila.integrity/executables/application.wasm",
        "/applications//bundles/example.xila.integrity/executables/application.wasm",
        "/applications/bundles/.incoming-1/executables/application.wasm",
    ] {
        assert_eq!(
            run(&standard, &["--developer-mode", refused]).await,
            Err(1),
            "{refused}"
        );
    }
}

/// Core gives the name of the task to the user as the source of a message.
#[task::test]
async fn only_a_verified_package_gives_its_name_to_the_task() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task_manager = standard.context.task_manager;
    let task = task_manager.get_current_task_identifier().await;
    let runtime = task_manager.get_name(task).unwrap();
    let binary = guest();

    // The file name of an unmanaged executable is not verified.
    let unmanaged = "/temporary/example.xila.integrity.wasm";
    File::write_to_path(file_system, task, unmanaged, &binary)
        .await
        .unwrap();
    assert_eq!(
        run(&standard, &["--developer-mode", unmanaged]).await,
        Ok(())
    );
    assert_eq!(task_manager.get_name(task).unwrap(), runtime);

    install(file_system, task, None, &binary).await;
    assert_eq!(run(&standard, &[PATH]).await, Err(1));
    assert_eq!(task_manager.get_name(task).unwrap(), runtime);

    let manifest = manifest_for(IDENTIFIER, EXECUTABLE, &binary);
    let manifest_path = format!("{BUNDLE}/{MANIFEST_PATH}");
    File::write_to_path(file_system, task, manifest_path.as_str(), &manifest)
        .await
        .unwrap();
    seal(file_system, task, &manifest_path, 0o444).await;
    assert_eq!(run(&standard, &[PATH]).await, Ok(()));
    assert_eq!(
        task_manager.get_name(task).unwrap(),
        [PACKAGE_NAME_PREFIX, IDENTIFIER].concat()
    );
}
