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

const DISK_SIZE: usize = 512 * 1024;
const DATA: &str = "/users/root/applications/example.xila.native/data/notes";
const ARCHIVE: &str = "/temporary/upgrade.xpk";

struct UpgradeDisk {
    memory: MemoryDevice<512>,
    writes_left: AtomicUsize,
}

impl UpgradeDisk {
    fn new() -> &'static Self {
        Box::leak(Box::new(Self {
            memory: MemoryDevice::new(DISK_SIZE),
            writes_left: AtomicUsize::new(usize::MAX),
        }))
    }

    fn image(&self) -> Vec<u8> {
        let mut bytes = alloc::vec![0; DISK_SIZE];
        let context = &mut Context::from_waker(core::task::Waker::noop());
        assert_eq!(
            self.memory.read(context, &mut bytes, 0),
            Poll::Ready(Ok(DISK_SIZE))
        );
        bytes
    }

    fn restore(&self, image: &[u8]) {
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
        self.memory.write(context, bytes, position)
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

async fn mount(standard: &Standard<'static>, filesystem: little_fs::FileSystem) -> Device {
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

#[task::test]
async fn recover_finishes_an_interrupted_upgrade_after_remount() {
    let standard = testing::initialize(false, false).await;
    let disk = UpgradeDisk::new();
    let options = || little_fs::Options::new(256);
    let mut device = mount(
        &standard,
        little_fs::FileSystem::new_format(disk, options()).unwrap(),
    )
    .await;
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
    write(
        device.vfs,
        device.task,
        KEY_PATH,
        public_key(&developer).as_bytes(),
    )
    .await;
    device
        .install(
            "install",
            &Fixture::native("1.0.0", &developer).archive(),
            KEY_PATH,
        )
        .await
        .unwrap();
    let mut upgrade = Fixture::native("2.0.0", &developer);
    upgrade.program_bytes = b"\x7fELF native program, second version";
    write(device.vfs, device.task, ARCHIVE, &upgrade.archive()).await;
    // The install and archive write close their files before taking the image.
    let image = disk.image();
    let previous = LAYOUT.bundle(&format!(".previous-{NAME}"));
    let installed = LAYOUT.bundle(NAME);

    // Verify that the upgrade works on this disk and count its writes.
    let arguments = ["upgrade", ARCHIVE, "--public-key", KEY_PATH];
    let mut device = mount(
        &standard,
        little_fs::FileSystem::new(disk, options()).unwrap(),
    )
    .await;
    assert_eq!(device.installed_version().await.as_deref(), Some("1.0.0"));
    let starting_count = usize::MAX - 1;
    disk.writes_left.store(starting_count, Ordering::Relaxed);
    package(&mut device.standard, &arguments).await.unwrap();
    let write_count = starting_count - disk.writes_left.load(Ordering::Relaxed);

    // Before the first rename the old version is installed. After the second
    // rename the new version is installed. Bisect the write counts to find
    // the interval between those operations.
    let mut candidates = 0..write_count;
    while candidates.start < candidates.end {
        let writes = candidates.start + (candidates.end - candidates.start) / 2;
        disk.restore(&image);
        let mut device = mount(
            &standard,
            little_fs::FileSystem::new(disk, options()).unwrap(),
        )
        .await;
        disk.writes_left.store(writes, Ordering::Relaxed);
        let result = package(&mut device.standard, &arguments).await;
        // The interrupted mount stays unused. Reopen the data that reached
        // the disk before the write failure.
        disk.writes_left.store(usize::MAX, Ordering::Relaxed);

        let mut device = mount(
            &standard,
            little_fs::FileSystem::new(disk, options()).unwrap(),
        )
        .await;
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        if let Some(version) = device.installed_version().await {
            match version.as_str() {
                "1.0.0" => candidates.start = writes + 1,
                "2.0.0" => candidates.end = writes,
                _ => panic!("Unexpected installed version after {writes} writes: {version}"),
            }
            continue;
        }
        assert!(storage.exists(transaction::JOURNAL).await.unwrap());
        assert!(storage.exists(&previous).await.unwrap());
        assert!(
            result.is_err(),
            "Upgrade returned success after {writes} writes"
        );

        let output = recover(&mut device).await;
        assert!(output.contains("completed."), "{output}");
        assert_eq!(device.installed_version().await.as_deref(), Some("2.0.0"));
        let origin = repository::origin(device.vfs, device.task, NAME)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(origin.version, "2.0.0");
        for (path, expected) in [
            (
                format!("{installed}/executables/hello"),
                upgrade.program_bytes,
            ),
            (format!("{installed}/shortcuts/main.json"), SHORTCUT),
            (String::from(DATA), b"user notes".as_slice()),
        ] {
            assert_eq!(
                storage.read(&path, 512).await.unwrap().as_deref(),
                Some(expected)
            );
        }
        assert!(!storage.exists(transaction::JOURNAL).await.unwrap());
        assert_eq!(storage.list(install::INSTALLED_ROOT).await.unwrap(), [NAME]);
        assert_eq!(recover(&mut device).await.trim(), "Nothing to recover.");
        return;
    }
    panic!("No cut in {write_count} writes left a journal and the previous bundle on disk");
}
