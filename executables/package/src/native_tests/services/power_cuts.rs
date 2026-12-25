//! Power cuts during a change of the services.

use super::{
    super::recovery::{UpgradeDisk, mount},
    *,
};
use xila::{little_fs, virtual_file_system};

/// Cut the power after each disk write of `command`, after installing each
/// archive in `setup` (the first with `install`, the rest with `upgrade`). The
/// command reads the archive `offered`. `services` gives the services of a
/// version. If it gives none for the first version, the administrator did not
/// approve them.
///
/// The command runs one time and the test replays its writes. A recovery runs
/// for each state that differs from the one before.
async fn cut_power(
    setup: &[&[u8]],
    offered: &[u8],
    command: &[&str],
    services: impl Fn(Option<&str>) -> Vec<(String, String)>,
) {
    /// The writes around a cut that show whether it is inside a block.
    const MARGIN: usize = 16;
    let standard = testing::initialize(false, false).await;
    let disk = UpgradeDisk::new();
    let options = || little_fs::Options::new(256);
    let filesystem = little_fs::FileSystem::new_format(disk, options()).unwrap();
    let restart = async || {
        let filesystem = little_fs::FileSystem::new(disk, options()).unwrap();
        mount(&standard, filesystem).await
    };
    let device = mount(&standard, filesystem).await;
    let (vfs, task) = (device.vfs, device.task);
    let tasks = standard.context.task_manager;
    tasks.set_user(task, UserIdentifier::ROOT).unwrap();
    virtual_file_system::hierarchy::create_default_hierarchy(vfs, task)
        .await
        .unwrap();
    write(vfs, task, KEY_PATH, public_key(&signer(1)).as_bytes()).await;
    for (index, archive) in setup.iter().enumerate() {
        let step = if index == 0 { INSTALL } else { UPGRADE };
        run(&device, archive, &allowed(step)).await.unwrap();
        if index == 0 && services(Some("1.0.0")).is_empty() {
            disable_services(&device).await;
        }
    }
    write(vfs, task, ARCHIVE, offered).await;

    let mut image = disk.image();
    let mut device = restart().await;
    *disk.recorded.lock().unwrap() = Some(Vec::new());
    package(&mut device.standard, command).await.unwrap();
    let writes = disk.recorded.lock().unwrap().take().unwrap();
    let result = disk.image();

    let mut versions = Vec::new();
    let mut previous = None;
    for (count, (position, bytes)) in writes.iter().enumerate() {
        let position = *position as usize;
        image[position..position + bytes.len()].copy_from_slice(bytes);
        // The file system fills a new block with hundreds of adjacent writes. A
        // change is not visible in the middle of them.
        let around = count
            .checked_sub(MARGIN)
            .and_then(|start| writes.get(start..count + MARGIN));
        if around.is_some_and(|writes| {
            writes.is_sorted_by(|(one, bytes), (next, _)| one + bytes.len() as Size == *next)
        }) {
            continue;
        }
        disk.restore(&image);
        let mut device = restart().await;
        let files = installed(&device).await;
        let mut storage = transaction::VirtualStorage::new(device.vfs, device.task);
        let journal = storage.read(transaction::JOURNAL, 4096).await.unwrap();
        // The names of the bundles change with the installed version.
        let bundles = storage.list(install::INSTALLED_ROOT).await.unwrap();
        let state = Some((files.clone(), journal, bundles));
        if state == previous {
            continue;
        }
        previous = state;

        // The next boot starts only services of the installed version, or of
        // both versions while an upgrade has no bundle in place. Core ignores a
        // marker and a file that is not complete.
        let version = device.installed_version().await;
        for file in files {
            if !file.0.ends_with(".json") || services::Service::from_json(&file.1).is_none() {
                continue;
            }
            let known = if version.is_none() && matches!(command[0], "upgrade" | "rollback") {
                ["1.0.0", "2.0.0"]
                    .iter()
                    .all(|version| services(Some(version)).contains(&file))
            } else {
                services(version.as_deref()).contains(&file)
            };
            assert!(known, "{count} writes, {version:?}: {file:?}");
        }

        #[cfg(feature = "fleet")]
        let pending = crate::services::pending(&mut storage).await.unwrap();
        // A boot clears the static data.
        #[cfg(feature = "fleet")]
        crate::fleet::RESTART_NEEDED.store(false, Ordering::Relaxed);

        // A recovery gives the installed version its services. The task of the fleet
        // then restarts the device, also when a person ran the command.
        package(&mut device.standard, &["recover"]).await.unwrap();
        #[cfg(feature = "fleet")]
        assert_eq!(
            crate::fleet::RESTART_NEEDED.load(Ordering::Relaxed),
            !pending.is_empty(),
            "{count} writes"
        );
        let version = device.installed_version().await;
        let files = installed(&device).await;
        assert_eq!(
            files,
            services(version.as_deref()),
            "{count} writes, {version:?}"
        );
        if !versions.contains(&version) {
            versions.push(version);
        }
    }
    assert!(image == result, "the replay gives the disk of the command");
    assert_eq!(versions.len(), 2, "the cuts cover both results");
}

#[task::test]
async fn a_power_cut_leaves_only_services_of_the_installed_version() {
    let developer = signer(1);
    let (first, second) = ([SENSOR, LOGGER], [SENSOR, NEW_LOGGER, CLEANER]);
    let old = fixture("1.0.0", &developer, &first).archive();
    let new = fixture("2.0.0", &developer, &second).archive();
    let services = |version: Option<&str>| match version {
        Some("1.0.0") => expected(&first),
        Some("2.0.0") => expected(&second),
        _ => Vec::new(),
    };
    cut_power(&[], &old, &allowed(INSTALL), services).await;
    cut_power(&[&old], &new, &allowed(UPGRADE), services).await;
    cut_power(&[&old], b"", &["remove", NAME], services).await;
}

#[cfg(feature = "package-rollback")]
#[task::test]
async fn a_power_cut_during_service_rollback_leaves_consistent_services() {
    let developer = signer(1);
    let (first, second) = ([SENSOR, LOGGER], [SENSOR, NEW_LOGGER, CLEANER]);
    let old = fixture("1.0.0", &developer, &first).archive();
    let new = fixture("2.0.0", &developer, &second).archive();
    let services = |version: Option<&str>| match version {
        Some("1.0.0") => expected(&first),
        Some("2.0.0") => expected(&second),
        _ => Vec::new(),
    };
    let rollback = ["rollback", NAME, ARCHIVE, "--public-key", KEY_PATH, ALLOWED];
    cut_power(&[&old, &new], &old, &rollback, services).await;
}

#[task::test]
async fn a_power_cut_enables_no_service_of_the_old_version() {
    let developer = signer(1);
    let (first, second) = ([SENSOR, LOGGER], [SENSOR, CLEANER]);
    let old = fixture("1.0.0", &developer, &first).archive();
    let new = fixture("2.0.0", &developer, &second).archive();
    let services = |version: Option<&str>| match version {
        Some("2.0.0") => expected(&second),
        _ => Vec::new(),
    };
    cut_power(&[&old], &new, &allowed(UPGRADE), services).await;
}
