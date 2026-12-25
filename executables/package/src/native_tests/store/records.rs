//! The images of installed native programs, which only the records in the bundles name.
use super::*;
use crate::images::{STEPS_TO_FAILURE, reconcile};
use core::fmt;
use portable_atomic::AtomicU32;
use xila::log::{self, Level, LoggerTrait};

const BUNDLE_PROGRAM: &str = "executables/hello";
const IMAGE: &[u8] = b"a relocated native image";
const UNUSED: &[u8] = b"an image without an owner";

/// The start of an extent that the installer must not read.
static UNREAD: AtomicU32 = AtomicU32::new(u32::MAX);

pub(super) fn is_unread(offset: u32, length: u32) -> bool {
    (offset..offset + length).contains(&UNREAD.load(Ordering::Relaxed))
}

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
    let generation = &generation.to_le_bytes()[..];
    [b"\x7fXCS\x01", generation, &[1], &hash(image).unwrap()].concat()
}

fn path(package: &str, file: &str) -> String {
    format!("{}/{file}", LAYOUT.bundle(package))
}

/// Write `image` to the store without a claim, as the installation of a program does.
fn activate(index: &Index, image: &[u8]) -> u32 {
    let mut writer = index.store.reserve(image.len() as u32).unwrap();
    writer.write(image).unwrap();
    let verified = writer.verify(digest(image)).unwrap();
    verified.activate().unwrap()
}

fn active(index: &Index) -> Vec<u32> {
    let mut generations = Vec::new();
    while let Some((next, _)) = index
        .store
        .next_active(generations.last().copied().unwrap_or(0))
        .unwrap()
    {
        generations.push(next);
    }
    generations
}

/// A native package (`NAME`) with its image in the first extent, and a WebAssembly
/// package (`OTHER`). It gives the generations of the two images.
async fn install() -> (Device, &'static Index, u32, u32) {
    log::initialize(&WARNINGS).unwrap();
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(6));
    let key = signer(1);
    let native = Fixture::native("1.0.0", &key).archive();
    write(device.vfs, device.task, ARCHIVE, &native).await;
    index.run(&mut device, INSTALL).await;
    let generation = activate(index, IMAGE);
    let program = path(NAME, BUNDLE_PROGRAM);
    let bytes = record(generation, IMAGE);
    write(device.vfs, device.task, &program, &bytes).await;
    assert_eq!(device.mode(BUNDLE_PROGRAM).await, PROGRAM_MODE);
    let mut other = Fixture::webassembly("1.0.0", &key);
    (other.name, other.program_bytes) = (OTHER, FIRST);
    write(device.vfs, device.task, ARCHIVE, &other.archive()).await;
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
    let unused = activate(index, UNUSED);
    index
        .store
        .inspect(unused, digest(UNUSED), |_, address| {
            assert_eq!(address, 2 * BLOCK as usize)
        })
        .unwrap();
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

/// The device loses power after each write of an upgrade. The new bundle gets its record
/// before the recovery, because the installer does not write records yet.
#[task::test]
async fn an_interrupted_upgrade_keeps_the_image_of_the_selected_version() {
    let standard = testing::initialize(false, false).await;
    let disk = UpgradeDisk::new();
    let mut device = format_disk(&standard, disk).await;
    let mut flash = erased(2);
    let index = Index::open(Some(disk), &flash);
    *disk.recorded.lock().unwrap() = Some(Vec::new());
    let key = signer(1);
    let archive = Fixture::native("1.0.0", &key).archive();
    write(device.vfs, device.task, ARCHIVE, &archive).await;
    index.run(&mut device, INSTALL).await;
    let (old, new) = (activate(index, IMAGE), activate(index, UNUSED));
    let old_record = record(old, IMAGE);
    let program = path(NAME, BUNDLE_PROGRAM);
    write(device.vfs, device.task, &program, &old_record).await;
    let archive = Fixture::native("2.0.0", &key).archive();
    write(device.vfs, device.task, ARCHIVE, &archive).await;
    replay_flash(disk, &mut flash);
    let mut image = disk.image();
    index.run(&mut device, UPGRADE).await;
    let writes = disk.recorded.lock().unwrap().take().unwrap();
    let mut found = std::collections::BTreeSet::new();
    for (position, bytes) in writes.iter().filter(|(position, _)| *position < FLASH) {
        image[*position as usize..][..bytes.len()].copy_from_slice(bytes);
        disk.restore(&image);
        let filesystem = little_fs::FileSystem::new(disk, options()).unwrap();
        let mut device = mount(&standard, filesystem).await;
        let index = Index::open(None, &flash);
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        let is_open = storage.exists(transaction::JOURNAL).await.unwrap();
        for name in storage.list(install::INSTALLED_ROOT).await.unwrap() {
            let program = path(&name, BUNDLE_PROGRAM);
            // The cut can leave a file of the staging directory without its attributes.
            let Ok(Some(bytes)) = storage.read(&program, 512).await else {
                continue;
            };
            if bytes != old_record {
                write(device.vfs, device.task, &program, &record(new, UNUSED)).await;
            }
            for prefix in [".incoming-", ".previous-"] {
                if is_open && name.starts_with(prefix) {
                    found.insert(prefix.to_string());
                }
            }
        }
        if is_open {
            let result = reconcile(device.vfs, device.task, index).await;
            assert_eq!(result, None);
            assert_eq!(active(index), [old, new]);
        }
        index.run(&mut device, RECOVER).await;
        let version = device.installed_version().await.unwrap();
        let kept = if version == "1.0.0" { old } else { new };
        assert_eq!(active(index), [kept], "{version}");
        found.insert(version);
    }
    let found: Vec<_> = found.iter().map(String::as_str).collect();
    assert_eq!(found, [".incoming-", ".previous-", "1.0.0", "2.0.0"]);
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
    let mut program = Fixture::native("2.0.0", &key);
    program.program_bytes = &bytes;
    let mut resource = Fixture::native("2.0.0", &key);
    resource.services = &[("resources/record", "\x7fXCS")];
    let mut webassembly = Fixture::webassembly("2.0.0", &key);
    (webassembly.name, webassembly.program_bytes) = (OTHER, &bytes);
    for fixture in [&program, &resource, &webassembly] {
        write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
        let arguments: Vec<_> = UPGRADE.iter().map(|word| word.to_string()).collect();
        let refused = crate::run(&mut device.standard, &arguments, index).await;
        let error = refused.unwrap_err();
        assert!(error.contains("record of the code store"), "{error}");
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
    accepted.services = &services;
    write(device.vfs, device.task, ARCHIVE, &accepted.archive()).await;
    index.run(&mut device, UPGRADE).await;
    // The new bundle has an ELF file and no record.
    assert_eq!(active(index), [module]);
}
