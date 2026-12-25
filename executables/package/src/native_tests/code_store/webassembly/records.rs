//! The images of installed native programs, which only the records in the bundles name.
use super::*;
use crate::{
    code_store::{STEPS_TO_FAILURE, reconcile},
    native_tests::code_store::native::{self, activate, active},
};
use core::fmt;
use xila::{
    log::{self, Level, LoggerTrait},
    native_loader::StoredRecord,
};

const BUNDLE_PROGRAM: &str = "executables/hello";
const IMAGE: &[u8] = b"a relocated native image";
const UNUSED: &[u8] = b"an image without an owner";

/// Keeps the warnings. Each test has its own process.
struct Warnings(Mutex<Vec<String>>);

static WARNINGS: Warnings = Warnings(Mutex::new(Vec::new()));

impl LoggerTrait for Warnings {
    fn enabled(&self, level: Level) -> bool {
        level == Level::Warning
    }
    fn write(&self, _: fmt::Arguments) {}
    fn log(&self, record: &log::Record) {
        let message = record.arguments.to_string();
        self.0.lock().unwrap().push(message);
    }
}

fn record(generation: u32, image: &[u8]) -> Vec<u8> {
    let digest = digest(image);
    StoredRecord { generation, digest }.encode().to_vec()
}

fn path(package: &str, file: &str) -> String {
    format!("{}/{file}", LAYOUT.bundle(package))
}

async fn webassembly_package(device: &Device) {
    let key = signer(1);
    let mut other = Fixture::webassembly("1.0.0", &key);
    (other.name, other.program_bytes) = (OTHER, FIRST);
    write(device.vfs, device.task, ARCHIVE, &other.archive()).await;
}

/// A native package (`NAME`) with its image in the first extent, and a WebAssembly
/// package (`OTHER`). It gives the generations of the two images.
async fn install() -> (Device, &'static Index, u32, u32) {
    log::initialize(&WARNINGS).unwrap();
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(6));
    native::supply(&device, "1.0.0", &native::elf(1)).await;
    index.run(&mut device, INSTALL).await;
    // These tests do not need a program that starts.
    let (installed, stored) = index.store.next_active(0).unwrap().unwrap();
    index.store.retire(installed, stored).unwrap();
    let generation = activate(index, IMAGE);
    let program = path(NAME, BUNDLE_PROGRAM);
    let bytes = record(generation, IMAGE);
    write(device.vfs, device.task, &program, &bytes).await;
    assert_eq!(device.mode(BUNDLE_PROGRAM).await, PROGRAM_MODE);
    webassembly_package(&device).await;
    index.run(&mut device, INSTALL).await;
    let module = index.check(FIRST);
    assert_eq!(active(index), [generation, module]);
    WARNINGS.0.lock().unwrap().clear();
    (device, index, generation, module)
}

#[task::test]
async fn a_record_protects_its_image_without_a_read_of_it() {
    let (mut device, index, generation, module) = install().await;
    let unused = activate(index, UNUSED);
    assert_eq!(active(index), [generation, module, unused]);
    UNREAD.store(2 * BLOCK, Ordering::Relaxed);
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [generation, module]);
    assert_eq!(index.check(FIRST), module);
    assert!(WARNINGS.0.lock().unwrap().is_empty());
}

/// Replace the record, then expect that only the image of the module stays.
async fn unprotected(change: impl FnOnce(u32) -> Vec<u8>, is_damaged: bool) {
    let (mut device, index, generation, module) = install().await;
    let program = path(NAME, BUNDLE_PROGRAM);
    write(device.vfs, device.task, &program, &change(generation)).await;
    activate(index, UNUSED);
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [module]);
    assert_eq!(index.check(FIRST), module);
    let warnings = WARNINGS.0.lock().unwrap();
    assert_eq!(warnings.len(), usize::from(is_damaged), "{warnings:?}");
    assert!(warnings.iter().all(|warning| warning.contains(NAME)));
}

#[task::test]
async fn a_record_with_another_digest_protects_nothing() {
    unprotected(|generation| record(generation, UNUSED), false).await;
}

#[task::test]
async fn a_record_with_another_version_protects_nothing() {
    let change = |generation| {
        let mut bytes = record(generation, IMAGE);
        bytes[4] = 2;
        bytes
    };
    unprotected(change, true).await;
}

#[task::test]
async fn a_record_with_another_suite_protects_nothing() {
    let change = |generation| {
        let mut bytes = record(generation, IMAGE);
        bytes[9] = 2;
        bytes
    };
    unprotected(change, true).await;
}

#[task::test]
async fn an_elf_file_protects_nothing() {
    unprotected(|_| [PROGRAM, &[0; 4096]].concat(), false).await;
}

#[task::test]
async fn an_elf_file_with_the_size_of_a_record_protects_nothing() {
    let change = |generation| {
        let mut bytes = record(generation, IMAGE);
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes
    };
    unprotected(change, false).await;
}

#[task::test]
async fn a_record_in_a_webassembly_package_protects_nothing() {
    let (mut device, index, generation, module) = install().await;
    let unused = activate(index, UNUSED);
    let bytes = record(unused, UNUSED);
    write(device.vfs, device.task, &path(OTHER, PROGRAM_PATH), &bytes).await;
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [generation, module]);
}

#[task::test]
async fn the_image_of_a_removed_package_retires() {
    let (mut device, index, generation, module) = install().await;
    let lease = index
        .store
        .acquire(generation, digest(IMAGE), Check::FirstUse);
    index.run(&mut device, REMOVE).await;
    assert_eq!(active(index), [module]);
    // The running program keeps its extent. Five of the six extents are not in use.
    let reserve = |blocks| index.store.reserve(blocks * BLOCK).map(drop);
    assert_eq!(reserve(5), Err(Error::Full));
    drop(lease.unwrap());
    assert_eq!(index.store.reserve(1).unwrap().offset(), 2 * BLOCK);
}

#[task::test]
async fn nothing_retires_after_a_failed_read_or_allocation() {
    let (mut device, index, generation, module) = install().await;
    let unused = activate(index, UNUSED);
    let claim = format!("{CLAIMS}/99");
    write(device.vfs, device.task, &claim, b"dead").await;
    // The packages. The search, the list, the attributes, the record and the allocation
    // of the native package. The search, the list and the attributes of the other one.
    for step in 0..9 {
        STEPS_TO_FAILURE.store(step, Ordering::Relaxed);
        index.run(&mut device, RECOVER).await;
        assert_eq!(STEPS_TO_FAILURE.load(Ordering::Relaxed), usize::MAX);
        assert_eq!(active(index), [generation, module, unused], "{step}");
        assert_eq!(index.check(FIRST), module);
        assert!(on_disk(&device, &claim).await);
        let warnings = core::mem::take(&mut *WARNINGS.0.lock().unwrap());
        assert!(warnings[0].contains("injected failure"), "{warnings:?}");
    }
    STEPS_TO_FAILURE.store(9, Ordering::Relaxed);
    index.run(&mut device, RECOVER).await;
    assert_eq!(STEPS_TO_FAILURE.load(Ordering::Relaxed), 0);
    assert_eq!(active(index), [generation, module]);
    assert!(!on_disk(&device, &claim).await);
}

#[task::test]
async fn a_bundle_without_programs_is_not_a_failed_read() {
    let (mut device, index, generation, module) = install().await;
    activate(index, UNUSED);
    let empty = LAYOUT.bundle("example.xila.empty");
    repository::ensure_directory(device.vfs, device.task, &empty)
        .await
        .unwrap();
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [generation, module]);
}

#[task::test]
async fn nothing_retires_while_the_journal_is_open() {
    let (mut device, index, generation, module) = install().await;
    let unused = activate(index, UNUSED);
    write(device.vfs, device.task, transaction::JOURNAL, b"open").await;
    let result = reconcile(device.vfs, device.task, index).await;
    assert_eq!(result, None);
    assert_eq!(active(index), [generation, module, unused]);
    let journal = Path::from_str(transaction::JOURNAL);
    device.vfs.remove(device.task, journal).await.unwrap();
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [generation, module]);
}

#[task::test]
async fn a_damaged_manifest_keeps_the_image() {
    let (mut device, index, generation, module) = install().await;
    let manifest = path(NAME, xila_package_manifest::MANIFEST_PATH);
    write(device.vfs, device.task, &manifest, b"damaged").await;
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [generation, module]);
}

#[task::test]
async fn an_archive_with_a_record_is_refused() {
    let (mut device, index, generation, module) = install().await;
    let installed = read(&device, &path(NAME, BUNDLE_PROGRAM)).await;
    let key = signer(1);
    let bytes = record(generation, IMAGE);
    let program = native::elf(2);
    let mut record = Fixture::native("2.0.0", &key);
    record.program_bytes = &bytes;
    let mut resource = Fixture::native("2.0.0", &key);
    resource.program_bytes = &program;
    resource.services = &[("resources/record", "\x7fXCS")];
    let mut webassembly = Fixture::webassembly("2.0.0", &key);
    (webassembly.name, webassembly.program_bytes) = (OTHER, &bytes);
    for (fixture, expected) in [
        (&record, "cannot run from the code store"),
        (&resource, "record of the code store"),
        (&webassembly, "record of the code store"),
    ] {
        write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
        let arguments: Vec<_> = UPGRADE.iter().map(|word| word.to_string()).collect();
        let refused = crate::run(&mut device.standard, &arguments, index).await;
        let error = refused.unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert_eq!(active(index), [generation, module]);
        assert_eq!(index.check(FIRST), module);
        assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
        assert_eq!(read(&device, &path(NAME, BUNDLE_PROGRAM)).await, installed);
        // No staging directory stays.
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        let mut bundles = storage.list(install::INSTALLED_ROOT).await.unwrap();
        bundles.sort();
        assert_eq!(bundles, [NAME, OTHER]);
    }
    // The same bytes behind the first block are ordinary contents.
    let text = format!("{:512}\x7fXCS", "");
    let services = [("resources/record", text.as_str())];
    let mut accepted = Fixture::native("2.0.0", &key);
    accepted.program_bytes = &program;
    accepted.services = &services;
    write(device.vfs, device.task, ARCHIVE, &accepted.archive()).await;
    index.run(&mut device, UPGRADE).await;
    let [kept, new] = active(index)[..] else {
        panic!("not two images");
    };
    assert_eq!(kept, module);
    assert!(new > module);
}

/// The prepared modules are copies, so they give their space to a native program.
#[task::test]
async fn a_native_program_replaces_a_prepared_module() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(2));
    webassembly_package(&device).await;
    index.run(&mut device, INSTALL).await;
    index.check(FIRST);
    native::supply(&device, "1.0.0", &native::elf(1)).await;
    index.run(&mut device, INSTALL).await;
    let generation = native::check(index, &device, BUNDLE_PROGRAM, 1).await;
    assert_eq!(active(index), [generation]);
    assert!(index.is_empty());
    assert_eq!(read(&device, &path(OTHER, PROGRAM_PATH)).await, FIRST);
    index.run(&mut device, REMOVE).await;
    index.check(FIRST);
}
