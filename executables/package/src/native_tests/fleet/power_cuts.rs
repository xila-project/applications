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
