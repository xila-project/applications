//! Power cuts during a check of the fleet list.

use super::{
    super::recovery::{UpgradeDisk, mount},
    *,
};
use xila::{little_fs, virtual_file_system};

/// A device whose power fails after each disk write of one check.
struct Cuts {
    standard: Standard<'static>,
    disk: &'static UpgradeDisk,
    /// The disk after the writes that the test already replayed.
    image: Vec<u8>,
}

impl Cuts {
    async fn new() -> (Self, Device) {
        let standard = testing::initialize(false, false).await;
        let disk = UpgradeDisk::new();
        let options = little_fs::Options::new(256);
        let filesystem = little_fs::FileSystem::new_format(disk, options).unwrap();
        let device = mount(&standard, filesystem).await;
        let (vfs, task) = (device.vfs, device.task);
        let tasks = standard.context.task_manager;
        tasks.set_user(task, UserIdentifier::ROOT).unwrap();
        virtual_file_system::hierarchy::create_default_hierarchy(vfs, task)
            .await
            .unwrap();
        let image = Vec::new();
        (
            Self {
                standard,
                disk,
                image,
            },
            device,
        )
    }

    async fn restart(&self) -> Device {
        let options = little_fs::Options::new(256);
        let filesystem = little_fs::FileSystem::new(self.disk, options).unwrap();
        mount(&self.standard, filesystem).await
    }

    /// Return the disk writes of one check. Their replay gives the same disk.
    async fn record(&mut self, registry: &Registry) -> Vec<(Size, Vec<u8>)> {
        self.image = self.disk.image();
        let mut device = self.restart().await;
        Registry::mount_client(&device, registry.pages).await;
        *self.disk.recorded.lock().unwrap() = Some(Vec::new());
        package(&mut device.standard, APPLY).await.unwrap();
        let writes = self.disk.recorded.lock().unwrap().take().unwrap();
        let mut image = self.image.clone();
        for write in &writes {
            apply(&mut image, write);
        }
        assert!(image == self.disk.image());
        writes
    }

    /// Start the device with one more write on its disk.
    async fn replay(&mut self, write: &(Size, Vec<u8>)) -> Device {
        apply(&mut self.image, write);
        self.disk.restore(&self.image);
        self.restart().await
    }
}

fn apply(image: &mut [u8], (position, bytes): &(Size, Vec<u8>)) {
    let position = *position as usize;
    image[position..position + bytes.len()].copy_from_slice(bytes);
}

/// One check changes the fleet key, upgrades a package, installs one and removes
/// one. The test replays its disk writes and cuts the power after each one that
/// changes a record or a bundle. The next check gives the list each time.
#[task::test]
async fn the_next_check_completes_the_list_after_each_power_cut() {
    let (mut cuts, mut device) = Cuts::new().await;
    let developer = signer(1);
    let old = Fixture::native("1.0.0", &developer);
    let new = Fixture::native("2.0.0", &developer);
    let first = named(FIRST, "1.0.0", &developer);
    let last = named(LAST, "1.0.0", &developer);
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&old, &new, &first, &last]);
    publish(&registry, &list(8, &[&old, &last]));
    enrol(&device, &list(8, &[&old, &last]), false).await;
    package(&mut device.standard, APPLY).await.unwrap();
    rotate(&registry, 2);
    let wanted = FleetList {
        key_generation: 2,
        remove: alloc::vec![LAST.into()],
        ..list(1, &[&new, &first])
    };
    publish(&registry, &wanted);

    let writes = cuts.record(&registry).await;
    let mut previous = None;
    let mut saved_keys = Vec::new();
    for (count, write) in writes.iter().enumerate() {
        let mut device = cuts.replay(write).await;
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        let mut records = Vec::new();
        for path in [CONFIGURATION, LIST, transaction::JOURNAL] {
            records.push(storage.read(path, 8192).await.ok().flatten());
        }
        let bundles = storage.list(install::INSTALLED_ROOT).await.unwrap();
        let state = Some((records, bundles));
        if state == previous {
            continue;
        }
        previous = state;

        // The device is always in its fleet, with one of the two keys.
        let fleet = configuration(device.vfs, device.task).await.unwrap();
        let generation = fleet.unwrap().key.generation;
        if !saved_keys.contains(&generation) {
            saved_keys.push(generation);
        }
        Registry::mount_client(&device, registry.pages).await;
        package(&mut device.standard, APPLY)
            .await
            .unwrap_or_else(|problem| panic!("{count} writes: {problem}"));
        for (name, expected) in [(NAME, Some("2.0.0")), (FIRST, Some("1.0.0")), (LAST, None)] {
            let version = version(&device, name).await;
            assert_eq!(version.as_deref(), expected, "{count} writes: {name}");
        }
        assert_eq!(read(&device, LIST).await, Some(file(&wanted)));
    }
    assert_eq!(saved_keys, [1, 2], "the cuts cover both keys");
}

/// The installer closes the journal of the bundle before it writes the service files.
/// After a cut between the two, the boot starts no service and the check finds no
/// difference. The repair must then cause the restart.
#[cfg(feature = "package-services")]
#[task::test]
async fn a_power_cut_before_the_service_files_causes_a_restart() {
    use crate::fleet::RESTART_NEEDED;
    use xila::lifecycle::{Action, POWER_DEVICE_PATH, SYSTEM};

    const CONTENTS: &str = r#"{"executable":"/logger"}"#;
    let (mut cuts, device) = Cuts::new().await;
    let (vfs, task) = (device.vfs, device.task);
    // The check opens these streams. Files replace the devices of the board.
    let streams = "/devices/standard_io";
    vfs.create_directory(task, &streams).await.ok();
    for name in ["null", "output", "error"] {
        write(vfs, task, &format!("{streams}/{name}"), b"").await;
    }

    let developer = signer(1);
    let release = Fixture {
        services: &[("services/logger.json", CONTENTS)],
        ..Fixture::native("1.0.0", &developer)
    };
    let mut registry = Registry::mount(&device).await;
    registry.publish(&[&release]);
    enrol(&device, &list(1, &[]), true).await;
    publish(&registry, &list(2, &[&release]));

    let service = format!("{}/{NAME}.logger.json", xila::services::DIRECTORY.as_str());
    let writes = cuts.record(&registry).await;
    let mut previous = None;
    let mut interrupted = 0;
    for (count, write) in writes.iter().enumerate() {
        let device = cuts.replay(write).await;
        let (vfs, task) = (device.vfs, device.task);
        let mut storage = transaction::VirtualStorage::new(vfs, task);
        // Core starts only a service whose file is complete.
        let file = storage.read(&service, 1024).await.ok().flatten();
        let starts = file.as_deref() == Some(CONTENTS.as_bytes());
        let journal = storage.exists(transaction::JOURNAL).await.ok();
        let bundles = storage.list(install::INSTALLED_ROOT).await.unwrap();
        let services = storage.list(xila::services::DIRECTORY.as_str()).await;
        let is_interrupted =
            !starts && journal == Some(false) && bundles.iter().any(|name| name == NAME);
        let state = Some((file, journal, bundles, services.unwrap_or_default()));
        if state == previous {
            continue;
        }
        previous = state;

        // A boot clears the static data.
        RESTART_NEEDED.store(false, Ordering::Relaxed);
        Registry::mount_client(&device, registry.pages).await;
        if is_interrupted {
            interrupted += 1;
            // Without this device, the requests of the other cuts fail. The lifecycle
            // accepts one request in each process.
            vfs.mount_character_device(task, POWER_DEVICE_PATH, Power)
                .await
                .unwrap();
        }
        crate::fleet::schedule::repair(
            device.standard.context,
            task,
            #[cfg(feature = "code-store")]
            code_store::Index::blank(),
        )
        .await;
        if is_interrupted {
            assert!(RESTART_NEEDED.load(Ordering::Relaxed), "{count} writes");
        }
        assert!(check(&device).await, "{count} writes");
        if is_interrupted {
            assert_eq!(SYSTEM.action(), Some(Action::Restart), "{count} writes");
        }
        let file = storage.read(&service, 1024).await.unwrap();
        assert_eq!(file.as_deref(), Some(CONTENTS.as_bytes()), "{count} writes");
        let is_needed = RESTART_NEEDED.load(Ordering::Relaxed);
        assert!(starts || is_needed, "{count} writes");
    }
    assert_ne!(interrupted, 0, "no cut came before the service files");
}
