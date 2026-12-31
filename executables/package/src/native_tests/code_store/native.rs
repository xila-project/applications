//! Native programs that the installer writes to the code store, also after each power cut.
use super::*;
use crate::code_store::STEPS_TO_FAILURE;
use xila::native_loader::{StoredRecord, startup_accessor};

const PROGRAM: &str = "executables/hello";
/// The program needs two blocks of the store.
const LENGTH: usize = 5000;
const BLOCKS: u32 = 2;
/// The word that holds the address of the code after the installation.
const POINTER: usize = 432;
const CODE: usize = 448;
const SECTIONS: usize = LENGTH - 2 * 64;
/// The flags of the first segment and of the only section.
const SEGMENT_FLAGS: usize = 64 + 4;
const SECTION_FLAGS: usize = SECTIONS + 64 + 8;

/// An x86-64 program with the layout of the stored linker script of Core, linked at zero. Its
/// first instruction byte is `mark`.
pub(super) fn elf(mark: u8) -> Vec<u8> {
    let mut bytes = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0".to_vec();
    let mut put = |size: usize, values: &[usize]| {
        for value in values {
            bytes.extend_from_slice(&value.to_le_bytes()[..size]);
        }
    };
    put(2, &[3, 62]);
    put(4, &[1]);
    put(8, &[CODE, 64, SECTIONS]);
    put(4, &[0]);
    put(2, &[64, 56, 4, 64, 2, 0]);
    // The read-only data, the code, the dynamic section and the notes.
    for (kind, flags, start, size, align) in [
        (1, 4, 0, CODE, 16),
        (1, 5, CODE, SECTIONS - CODE, 16),
        (2, 4, 368, 64, 8),
        (4, 4, 292, 52, 4),
    ] {
        put(4, &[kind, flags]);
        put(8, &[start, start, start, size, size, align]);
    }
    let name = usize::from_le_bytes(*b"XILA\0\0\0\0");
    put(4, &[0, 5, 4, 1]);
    put(8, &[name]);
    put(4, &[xila_version::RUNNING.packed() as usize, 5, 8, 4]);
    put(8, &[name, 0]);
    put(8, &[POINTER, 8, CODE]);
    put(8, &[7, 344, 8, 24, 9, 24, 0, 0]);
    bytes.resize(LENGTH, 0);
    bytes[CODE] = mark;
    bytes[SECTIONS + 64 + 4] = 1;
    bytes[SECTION_FLAGS] = 2;
    bytes[SECTIONS + 64 + 32] = 1;
    bytes
}

fn native(version: &str, program: &[u8]) -> Vec<u8> {
    let key = signer(1);
    let mut fixture = Fixture::native(version, &key);
    fixture.program_bytes = program;
    fixture.archive()
}

pub(super) async fn supply(device: &Device, version: &str, program: &[u8]) {
    write(device.vfs, device.task, ARCHIVE, &native(version, program)).await;
}

/// Write `image` to the store without a claim, as the installation of a program does.
pub(super) fn activate(index: &Index, image: &[u8]) -> u32 {
    let mut writer = index.store.reserve(image.len() as u32).unwrap();
    writer.write(image).unwrap();
    let verified = writer.verify(digest(image)).unwrap();
    verified.activate().unwrap()
}

pub(super) fn active(index: &Index) -> Vec<u32> {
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

/// Run a command that the installer must refuse.
async fn refuse(index: &'static Index, device: &mut Device, words: &[&str]) -> String {
    let arguments: Vec<_> = words.iter().map(|word| word.to_string()).collect();
    let result = crate::run(&mut device.standard, &arguments, index).await;
    result.unwrap_err()
}

/// The generation of the image that `file` of the installed bundle names. The image must
/// be the program with `mark`, relocated to its address.
pub(super) async fn check(index: &Index, device: &Device, file: &str, mark: u8) -> u32 {
    let path = format!("{}/{file}", LAYOUT.bundle(NAME));
    let bytes = read(device, &path).await;
    let record = StoredRecord::decode(bytes.as_slice().try_into().unwrap()).unwrap();
    let inspect = |bytes: &[u8], _| {
        let word = |at: usize| usize::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        // The flash has another address after a power cut in a test.
        assert_eq!(word(POINTER) % BLOCK as usize, CODE);
        assert_eq!(word(336), startup_accessor as *const () as usize);
        assert_eq!((bytes.len(), bytes[CODE]), (LENGTH, mark));
    };
    let (generation, digest) = (record.generation, record.digest);
    let result = index.store.inspect(generation, digest, inspect);
    result.unwrap();
    generation
}

#[task::test]
async fn an_installed_program_is_a_record() {
    let mut device = Device::new().await;
    // The store has no space for a second version.
    let index = Index::open(None, &erased(2 * BLOCKS - 1));
    supply(&device, "1.0.0", &elf(1)).await;
    index.run(&mut device, INSTALL).await;
    let installed = check(index, &device, PROGRAM, 1).await;
    assert_eq!(device.mode(PROGRAM).await, PROGRAM_MODE);

    supply(&device, "2.0.0", &elf(2)).await;
    let error = refuse(index, &mut device, UPGRADE).await;
    assert!(error.contains("need 8192 bytes"), "{error}");
    assert_eq!(check(index, &device, PROGRAM, 1).await, installed);
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    index.run(&mut device, REMOVE).await;
    assert!(active(index).is_empty());
    index.run(&mut device, INSTALL).await;
    check(index, &device, PROGRAM, 2).await;
}

/// The package selects the path of its program.
#[task::test]
async fn a_path_cannot_select_the_exit_status() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(1));
    let key = signer(1);
    let program = elf(1);
    for path in ["executables/x at each boot", "executables/x rejected: y"] {
        let mut fixture = Fixture::native("1.0.0", &key);
        fixture.program = path;
        fixture.program_bytes = &program;
        write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
        let error = refuse(index, &mut device, INSTALL).await;
        assert!(error.ends_with(path), "{error}");
        assert_eq!(crate::exit_status::exit_status(&error).get(), 2, "{error}");
    }
}

#[task::test]
async fn a_refused_program_keeps_the_previous_version() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(2 * BLOCKS));
    supply(&device, "1.0.0", &elf(1)).await;
    index.run(&mut device, INSTALL).await;
    let installed = check(index, &device, PROGRAM, 1).await;
    let change = |position: usize, bits: u8| {
        let mut program = elf(2);
        program[position] ^= bits;
        program
    };
    // The header shows the first two before an erase, and the readback shows the third.
    for (program, expected) in [
        (
            change(0, 1),
            "cannot run from the code store: InvalidHeader",
        ),
        (change(SEGMENT_FLAGS, 2), "writable static data"),
        (change(SECTION_FLAGS, 1), "writable static data"),
        (elf(2)[..400].to_vec(), "cannot run from the code store"),
        (Vec::new(), "cannot run from the code store"),
    ] {
        supply(&device, "2.0.0", &program).await;
        let error = refuse(index, &mut device, UPGRADE).await;
        assert!(error.contains(expected), "{error}");
        assert!(error.contains(PROGRAM), "{error}");
        assert_eq!(check(index, &device, PROGRAM, 1).await, installed);
        assert_eq!(active(index), [installed]);
    }

    // The archive is not complete, but its program is active.
    let mut archive = native("2.0.0", &elf(2));
    archive.truncate(archive.len() - 1024);
    write(device.vfs, device.task, ARCHIVE, &archive).await;
    let error = refuse(index, &mut device, UPGRADE).await;
    assert!(error.contains("InvalidArchive"), "{error}");
    assert_eq!(active(index), [installed]);

    // The publisher is not known, or the store did not open.
    supply(&device, "2.0.0", &elf(2)).await;
    let untrusted = &["upgrade", ARCHIVE, "--allow-untrusted"];
    let error = refuse(index, &mut device, untrusted).await;
    assert!(error.contains("--public-key"), "{error}");
    index.is_open.set(false);
    let error = refuse(index, &mut device, UPGRADE).await;
    assert!(error.contains("did not open"), "{error}");
    index.is_open.set(true);
    index.run(&mut device, UPGRADE).await;
    check(index, &device, PROGRAM, 2).await;
}

/// The store has the only copy of a program.
#[task::test]
async fn only_an_image_without_a_record_retires() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(2 * BLOCKS));
    supply(&device, "1.0.0", &elf(1)).await;
    index.run(&mut device, INSTALL).await;
    let installed = check(index, &device, PROGRAM, 1).await;
    let unused = activate(index, b"an image without an owner");
    // The packages, then the search, the list, the attributes, the record and the
    // allocation of the native package.
    for step in 0..6 {
        STEPS_TO_FAILURE.store(step, Ordering::Relaxed);
        index.run(&mut device, RECOVER).await;
        assert_eq!(STEPS_TO_FAILURE.load(Ordering::Relaxed), usize::MAX);
        assert_eq!(active(index), [installed, unused], "{step}");
    }
    index.run(&mut device, RECOVER).await;
    assert_eq!(active(index), [installed]);
    check(index, &device, PROGRAM, 1).await;
}

#[task::test]
async fn a_second_program_retires_only_unused_images() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(2 * BLOCKS));
    // It leaves space for one program only.
    activate(index, &[7; LENGTH]);
    let (first, second) = (elf(1), elf(2));
    let key = signer(1);
    let mut fixture = Fixture::native("1.0.0", &key);
    fixture.program_bytes = &first;
    fixture.second_program = Some(&second);
    write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
    index.run(&mut device, INSTALL).await;
    let first = check(index, &device, PROGRAM, 1).await;
    let second = check(index, &device, SECOND_PROGRAM, 2).await;
    assert_eq!(active(index), [first, second]);

    // Both programs are necessary, and the first one is active before the refusal.
    index.run(&mut device, REMOVE).await;
    let index = Index::open(None, &erased(2 * BLOCKS - 1));
    let error = refuse(index, &mut device, INSTALL).await;
    assert!(error.contains("need 16384 bytes"), "{error}");
    assert!(error.contains(SECOND_PROGRAM), "{error}");
    assert!(active(index).is_empty());
}

/// Run `command` after `before`, then recover from a power cut in each of its writes:
/// after the first byte, the first half and the end.
async fn cut(before: &[&str], command: &[&str]) {
    let standard = testing::initialize(false, false).await;
    let disk = UpgradeDisk::new();
    let mut device = format_disk(&standard, disk).await;
    let mut flash = erased(2 * BLOCKS);
    let index = Index::open(Some(disk), &flash);
    *disk.recorded.lock().unwrap() = Some(Vec::new());
    supply(&device, "1.0.0", &elf(1)).await;
    if !before.is_empty() {
        index.run(&mut device, before).await;
    }
    if command == UPGRADE {
        supply(&device, "2.0.0", &elf(2)).await;
    }
    replay_flash(disk, &mut flash);
    let mut image = disk.image();
    index.run(&mut device, command).await;
    let writes = disk.recorded.lock().unwrap().take().unwrap();
    let mut versions = Vec::new();
    for (position, bytes) in &writes {
        for length in [1, bytes.len() / 2, bytes.len()] {
            let medium = if *position < FLASH {
                &mut image[*position as usize..]
            } else {
                &mut flash[(*position - FLASH) as usize..]
            };
            if medium[..length] == bytes[..length] && !versions.is_empty() {
                continue;
            }
            medium[..length].copy_from_slice(&bytes[..length]);
            disk.restore(&image);
            let filesystem = little_fs::FileSystem::new(disk, options()).unwrap();
            let mut device = mount(&standard, filesystem).await;
            let index = Index::open(None, &flash);
            // The installed version starts also before the recovery.
            let mark = |version: &str| if version == "1.0.0" { 1 } else { 2 };
            if let Some(version) = device.installed_version().await {
                check(index, &device, PROGRAM, mark(&version)).await;
            }
            index.run(&mut device, RECOVER).await;
            let version = device.installed_version().await;
            if let Some(version) = &version {
                let generation = check(index, &device, PROGRAM, mark(version)).await;
                assert_eq!(active(index), [generation]);
            } else {
                assert!(active(index).is_empty());
            }
            if !versions.contains(&version) {
                versions.push(version);
            }
        }
    }
    assert_eq!(versions.len(), 2, "{versions:?}");
}

#[task::test]
async fn recover_an_installation_cut_in_each_write() {
    cut(&[], INSTALL).await;
}

#[task::test]
async fn recover_an_upgrade_cut_in_each_write() {
    cut(INSTALL, UPGRADE).await;
}

#[task::test]
async fn recover_a_removal_cut_in_each_write() {
    cut(INSTALL, REMOVE).await;
}

/// The task has no command around it that gives the store to the installer.
#[cfg(feature = "fleet")]
#[task::test]
async fn the_task_of_a_fleet_installs_a_program() {
    let (device, mut registry) = fleet::member(true).await;
    let key = signer(1);
    let program = elf(1);
    let mut release = Fixture::native("1.0.0", &key);
    release.program_bytes = &program;
    registry.publish(&[&release]);
    fleet::publish(&registry, &fleet::list(2, &[&release]));
    let context = device.standard.context;
    let index = Index::open(None, &erased(BLOCKS));
    let checked = crate::fleet::schedule::run_check(context, device.task, None, index).await;
    assert!(checked.is_ok());
    let generation = check(index, &device, PROGRAM, 1).await;
    assert_eq!(active(index), [generation]);
}

/// The task installs a program and then replaces it. It reports each of the two lists.
#[cfg(feature = "fleet-report")]
#[task::test]
async fn the_task_of_a_fleet_reports_an_installed_program() {
    let (device, mut registry) = fleet::member(true).await;
    fleet::report::receive(&device, &registry).await;
    let key = signer(1);
    let context = device.standard.context;
    // One version replaces the other, so the store has space for two images.
    let index = Index::open(None, &erased(2 * BLOCKS));
    for (list, version, mark) in [(2, "1.0.0", 1), (3, "1.1.0", 2)] {
        let program = elf(mark);
        let mut release = Fixture::native(version, &key);
        release.program_bytes = &program;
        registry.publish(&[&release]);
        fleet::publish(&registry, &fleet::list(list, &[&release]));
        let checked = crate::fleet::schedule::run_check(context, device.task, None, index).await;
        assert!(checked.is_ok());
        let generation = check(index, &device, PROGRAM, mark).await;
        assert_eq!(active(index), [generation]);
        let report = fleet::report::last(&registry).unwrap();
        assert_eq!((report.packages.len(), &*report.result), (0, "complete"));
        assert_eq!(report.list.unwrap().version, list);
    }
}

/// The interpreter reads the program from its file, so the store has no image of it.
#[cfg(feature = "python-packages")]
#[task::test]
async fn a_python_program_stays_a_file() {
    let mut device = Device::new().await;
    let index = Index::open(None, &erased(1));
    let key = signer(1);
    let mut fixture = Fixture::native("1.0.0", &key);
    (fixture.target, fixture.program) = ("micropython", "executables/main.py");
    write(device.vfs, device.task, ARCHIVE, &fixture.archive()).await;
    let untrusted = &["install", ARCHIVE, "--allow-untrusted"];
    let error = refuse(index, &mut device, untrusted).await;
    assert!(error.contains("--public-key"), "{error}");
    index.run(&mut device, INSTALL).await;
    let path = format!("{}/executables/main.py", LAYOUT.bundle(NAME));
    assert_eq!(read(&device, &path).await, fixture.program_bytes);
    assert_eq!(device.mode("executables/main.py").await, PROGRAM_MODE);
    assert!(active(index).is_empty());
}
