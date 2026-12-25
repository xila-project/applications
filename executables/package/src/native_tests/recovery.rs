use super::*;
use xila::{
    file_system::{
        AccessFlags, ControlCommandIdentifier, CreateFlags, DirectBlockDevice, Flags, MemoryDevice,
    },
    io_error::Kind,
    little_fs,
    shared::AnyByLayout,
    virtual_file_system,
};
use xila_package_manager::installation::RECORD_SUFFIX;

const DISK_SIZE: usize = 512 * 1024;
const DATA: &str = "/users/root/applications/example.xila.native/data/notes";
const ARCHIVE: &str = "/temporary/upgrade.xpk";

/// The position and the bytes of a disk write.
type Write = (Size, Vec<u8>);

pub(super) struct UpgradeDisk {
    memory: MemoryDevice<512>,
    writes_left: AtomicUsize,
    /// The writes, while a test records them.
    pub(super) recorded: Mutex<Option<Vec<Write>>>,
}

impl UpgradeDisk {
    pub(super) fn new() -> &'static Self {
        Box::leak(Box::new(Self {
            memory: MemoryDevice::new(DISK_SIZE),
            writes_left: AtomicUsize::new(usize::MAX),
            recorded: Mutex::new(None),
        }))
    }

    pub(super) fn image(&self) -> Vec<u8> {
        let mut bytes = alloc::vec![0; DISK_SIZE];
        let context = &mut Context::from_waker(core::task::Waker::noop());
        assert_eq!(
            self.memory.read(context, &mut bytes, 0),
            Poll::Ready(Ok(DISK_SIZE))
        );
        bytes
    }

    pub(super) fn restore(&self, image: &[u8]) {
        let context = &mut Context::from_waker(core::task::Waker::noop());
        assert_eq!(
            self.memory.write(context, image, 0),
            Poll::Ready(Ok(DISK_SIZE))
        );
    }
}

impl MountOperations for UpgradeDisk {}
impl DirectBlockDevice for UpgradeDisk {}

impl DirectBaseOperations for UpgradeDisk {
    fn read(
        &self,
        context: &mut Context<'_>,
        bytes: &mut [u8],
        position: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        self.memory.read(context, bytes, position)
    }

    fn write(
        &self,
        context: &mut Context<'_>,
        bytes: &[u8],
        position: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        if self
            .writes_left
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                if left == usize::MAX {
                    Some(left)
                } else {
                    left.checked_sub(1)
                }
            })
            .is_err()
        {
            return Poll::Ready(Err(Kind::InputOutput));
        }
        if let Some(recorded) = self.recorded.lock().unwrap().as_mut() {
            recorded.push((position, bytes.to_vec()));
        }
        self.memory.write(context, bytes, position)
    }

    /// The file system clears a block with this call. The default makes one write for
    /// each byte, which multiplies the cuts without a new state for the file system.
    fn write_pattern(
        &self,
        context: &mut Context<'_>,
        pattern: &[u8],
        count: usize,
        position: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        self.write(context, &pattern.repeat(count), position)
    }

    fn control(
        &self,
        context: &mut Context<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<xila::io_error::Result<()>> {
        // The memory device can overwrite blocks without an erase.
        self.memory.control(context, command, input, output)
    }
}

pub(super) async fn mount(
    standard: &Standard<'static>,
    filesystem: little_fs::FileSystem,
) -> Device {
    let context = standard.context;
    let vfs = Box::leak(Box::new(
        virtual_file_system::initialize(
            context.task_manager,
            context.users_manager,
            context.time_manager,
            filesystem,
        )
        .unwrap(),
    ));
    let mut device_io = standard.duplicate().await.unwrap();
    device_io.context = Box::leak(Box::new(ExecutableContext::new(
        context.task_manager,
        context.users_manager,
        vfs,
        context.time_manager,
    )));
    let task = context.task_manager.get_current_task_identifier().await;
    Device {
        standard: device_io,
        vfs,
        task,
    }
}

async fn recover(device: &mut Device) -> String {
    const OUTPUT: &str = "/temporary/recovery-output";
    device.standard.standard_out = File::open(
        device.vfs,
        device.task,
        OUTPUT,
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    package(&mut device.standard, &["recover"]).await.unwrap();
    device.standard.standard_out.flush().await.unwrap();
    let mut bytes = Vec::new();
    File::read_from_path(device.vfs, device.task, OUTPUT, &mut bytes)
        .await
        .unwrap();
    String::from_utf8(bytes).unwrap()
}

const UPGRADE: &[&str] = &["upgrade", ARCHIVE, "--public-key", KEY_PATH];
const NEW_PROGRAM: &[u8] = b"\x7fELF native program, second version";

/// A disk with version 1.0.0 installed and the archive of version 2.0.0.
struct UpgradeTest {
    standard: Standard<'static>,
    disk: &'static UpgradeDisk,
    image: Vec<u8>,
}

impl UpgradeTest {
    async fn new() -> Self {
        let standard = testing::initialize(false, false).await;
        let disk = UpgradeDisk::new();
        let filesystem = little_fs::FileSystem::new_format(disk, Self::options()).unwrap();
        let mut device = mount(&standard, filesystem).await;
        device
            .standard
            .context
            .task_manager
            .set_user(device.task, UserIdentifier::ROOT)
            .unwrap();
        virtual_file_system::hierarchy::create_default_hierarchy(device.vfs, device.task)
            .await
            .unwrap();
        device
            .vfs
            .ensure_user_application_directories(device.task, UserIdentifier::ROOT, NAME)
            .await
            .unwrap();
        write(device.vfs, device.task, DATA, b"user notes").await;
        let developer = signer(1);
        let key = public_key(&developer);
        write(device.vfs, device.task, KEY_PATH, key.as_bytes()).await;
        let archive = Fixture::native("1.0.0", &developer).archive();
        device.install("install", &archive, KEY_PATH).await.unwrap();
        let mut upgrade = Fixture::native("2.0.0", &developer);
        upgrade.program_bytes = NEW_PROGRAM;
        write(device.vfs, device.task, ARCHIVE, &upgrade.archive()).await;
        // The install and archive write close their files before taking the image.
        let image = disk.image();
        Self {
            standard,
            disk,
            image,
        }
    }

    fn options() -> little_fs::Options {
        little_fs::Options::new(256)
    }

    /// Mount what is on the disk, as after a restart.
    async fn restart(&self) -> Device {
        self.disk.writes_left.store(usize::MAX, Ordering::Relaxed);
        let filesystem = little_fs::FileSystem::new(self.disk, Self::options()).unwrap();
        mount(&self.standard, filesystem).await
    }

    /// Upgrade the installed version until `writes` disk writes are done.
    async fn upgrade(&self, writes: usize) -> Result<(), String> {
        self.disk.restore(&self.image);
        let mut device = self.restart().await;
        assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
        self.disk.writes_left.store(writes, Ordering::Relaxed);
        // The interrupted mount stays unused.
        package(&mut device.standard, UPGRADE).await
    }

    /// Verify that the upgrade works on this disk and count its writes.
    async fn write_count(&self) -> usize {
        let starting_count = usize::MAX - 1;
        self.upgrade(starting_count).await.unwrap();
        starting_count - self.disk.writes_left.load(Ordering::Relaxed)
    }

    /// Stop the creation of `path` before its attributes are on the disk.
    async fn stop_creation(&self, path: &str, directory: bool) {
        let image = self.disk.image();
        let path = Path::from_str(path);
        for writes in 0..1024 {
            self.disk.restore(&image);
            let device = self.restart().await;
            self.disk.writes_left.store(writes, Ordering::Relaxed);
            let _ = if directory {
                Directory::create(device.vfs, device.task, path).await
            } else {
                File::write_to_path(device.vfs, device.task, path, b"data").await
            };
            let device = self.restart().await;
            let problem = device.vfs.get_statistics(&path).await.err();
            if problem == Some(Kind::MissingAttribute) {
                return;
            }
        }
        panic!("No cut leaves {path:?} without attributes");
    }

    /// A device that restarted after an upgrade stopped between its renames.
    async fn stop_between_the_renames(&self) -> Device {
        // Before the first rename the old version is installed. After the
        // second rename the new version is installed. Bisect the write counts
        // to find the interval between those operations.
        let write_count = self.write_count().await;
        let mut candidates = 0..write_count;
        while candidates.start < candidates.end {
            let writes = candidates.start + (candidates.end - candidates.start) / 2;
            let result = self.upgrade(writes).await;
            let device = self.restart().await;
            match device.installed_version().await.as_deref() {
                Some("1.0.0") => candidates.start = writes + 1,
                Some("2.0.0") => candidates.end = writes,
                Some(version) => {
                    panic!("Unexpected installed version after {writes} writes: {version}")
                }
                None => {
                    assert!(
                        result.is_err(),
                        "Upgrade returned success after {writes} writes"
                    );
                    assert!(on_disk(&device, transaction::JOURNAL).await);
                    let previous = LAYOUT.bundle(&format!(".previous-{NAME}"));
                    assert!(on_disk(&device, &previous).await);
                    return device;
                }
            }
        }
        panic!("No cut in {write_count} writes left a journal and the previous bundle on disk");
    }
}

pub(super) async fn on_disk(device: &Device, path: &str) -> bool {
    transaction::VirtualStorage::new(device.vfs, device.task)
        .exists(path)
        .await
        .unwrap()
}

/// Assert that `version` is installed with its own files and origin.
async fn assert_complete(device: &Device, version: &str) {
    assert_eq!(device.installed_version().await.as_deref(), Some(version));
    let origin = repository::origin(device.vfs, device.task, NAME).await;
    assert_eq!(origin.unwrap().unwrap().version, version);
    let program = if version == "1.0.0" {
        PROGRAM
    } else {
        NEW_PROGRAM
    };
    let installed = LAYOUT.bundle(NAME);
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    for (path, expected) in [
        (format!("{installed}/executables/hello"), program),
        (format!("{installed}/shortcuts/main.json"), SHORTCUT),
        (String::from(DATA), b"user notes".as_slice()),
    ] {
        let bytes = storage.read(&path, 512).await.unwrap();
        assert_eq!(bytes.as_deref(), Some(expected), "{path}");
    }
}

/// Assert that no trace of an operation remains.
async fn assert_clean(device: &Device) {
    let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
    assert!(!storage.exists(transaction::JOURNAL).await.unwrap());
    assert_eq!(storage.list(install::INSTALLED_ROOT).await.unwrap(), [NAME]);
}

#[task::test]
async fn recover_finishes_an_interrupted_upgrade_after_remount() {
    let test = UpgradeTest::new().await;
    let mut device = test.stop_between_the_renames().await;
    let output = recover(&mut device).await;
    assert!(output.contains("completed."), "{output}");
    assert_complete(&device, "2.0.0").await;
    assert_clean(&device).await;
    assert_eq!(recover(&mut device).await.trim(), "Nothing to recover.");
}

/// Each cut stops an upgrade after one more disk write. The task of the fleet
/// repairs the package at its start: the device is in no fleet, and it has no
/// network.
#[cfg(feature = "fleet")]
#[task::test]
async fn the_fleet_task_repairs_an_upgrade_after_each_disk_write() {
    use xila::task::signal::Signal;

    let test = UpgradeTest::new().await;
    let mut versions = Vec::new();
    let mut missing = 0;
    for writes in 0..=test.write_count().await {
        let result = test.upgrade(writes).await;
        let device = test.restart().await;
        let before = device.installed_version().await;
        missing += usize::from(before.is_none());
        let tasks = device.standard.context.task_manager;
        // The task stops when it starts to wait for its first check.
        tasks.send_signal(device.task, Signal::Termination).unwrap();
        crate::fleet::schedule::run(
            device.standard.context,
            device.task,
            core::time::Duration::from_secs(1),
            #[cfg(feature = "code-store")]
            code_store::Index::blank(),
        )
        .await;
        tasks.pop_signal(device.task).unwrap();
        let version = device.installed_version().await;
        let version = version.unwrap_or_else(|| panic!("no package after {writes} writes"));
        // The upgrade never goes back after the new version is in its place.
        assert!(before.is_none_or(|before| before == version || version == "2.0.0"));
        assert!(result.is_err() || version == "2.0.0", "{writes} writes");
        assert_complete(&device, &version).await;
        assert_clean(&device).await;
        if versions.last() != Some(&version) {
            versions.push(version);
        }
    }
    assert_eq!(versions, ["1.0.0", "2.0.0"]);
    assert_ne!(missing, 0, "no cut left the device without the package");
}

/// A power cut during a creation can leave an entry without attributes, which
/// the virtual file system refuses to open.
#[task::test]
async fn entries_without_attributes_do_not_stop_a_recovery() {
    let test = UpgradeTest::new().await;
    drop(test.stop_between_the_renames().await);
    let interrupted = test.disk.image();
    for journal in [true, false] {
        test.disk
            .restore(if journal { &interrupted } else { &test.image });
        let device = test.restart().await;
        let staging = LAYOUT.bundle(".incoming-b");
        Directory::create(device.vfs, device.task, Path::from_str(&staging))
            .await
            .unwrap();
        for path in [".incoming-a", ".incoming-b/executables"] {
            test.stop_creation(&LAYOUT.bundle(path), true).await;
        }
        for path in [
            &LAYOUT.bundle(".incoming-b/file"),
            &format!("{}.new", transaction::JOURNAL),
            &format!("{}.new", LAYOUT.origin(NAME)),
        ] {
            test.stop_creation(path, false).await;
        }
        let mut device = test.restart().await;
        recover(&mut device).await;
        assert_complete(&device, if journal { "2.0.0" } else { "1.0.0" }).await;
        assert_clean(&device).await;
    }
}

/// The origin pins the package key. A record that lost its attributes must not
/// read as missing, because an upgrade then accepts another key.
#[task::test]
async fn an_origin_without_attributes_is_refused() {
    let test = UpgradeTest::new().await;
    let path = LAYOUT.origin(NAME);
    let sibling = format!("{path}{RECORD_SUFFIX}");
    for incomplete in [&path, &sibling] {
        test.disk.restore(&test.image);
        let device = test.restart().await;
        device
            .vfs
            .remove(device.task, Path::from_str(&path))
            .await
            .unwrap();
        test.stop_creation(incomplete, false).await;

        let mut device = test.restart().await;
        let other = signer(2);
        write(
            device.vfs,
            device.task,
            OTHER_KEY_PATH,
            public_key(&other).as_bytes(),
        )
        .await;
        let archive = Fixture::native("2.0.0", &other).archive();
        let problem = device
            .install("upgrade", &archive, OTHER_KEY_PATH)
            .await
            .unwrap_err();
        assert!(problem.contains("invalid origin"), "{problem}");
        assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    }
    // A removal deletes the damaged record.
    test.disk.restore(&test.image);
    let mut device = test.restart().await;
    device
        .vfs
        .remove(device.task, Path::from_str(&path))
        .await
        .unwrap();
    test.stop_creation(&path, false).await;
    device = test.restart().await;
    package(&mut device.standard, &["remove", NAME])
        .await
        .unwrap();
    assert!(!on_disk(&device, &path).await);
}
