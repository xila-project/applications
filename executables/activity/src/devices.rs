//! The number of registered devices.
//!
//! Core mounts every device as a node `/devices/<class>/<name>`. It offers no
//! device counter, so Activity reads the two directory levels. Each entry costs
//! one short allocation that the read frees at once. Activity counts every few
//! seconds, not on every refresh.

use core::time::Duration;
use xila::{
    file_system::{Kind, Path},
    task::TaskIdentifier,
    virtual_file_system::{Directory, VirtualFileSystem},
};

/// Time between two counts. Devices change when a driver mounts or a peripheral
/// registers, not at the refresh rate.
pub const PERIOD: Duration = Duration::from_secs(5);

/// Counts the nodes below `/devices`, or returns `None` when the directory is
/// not readable. A node in `/devices` that is not a directory counts as one
/// device. Entries of a class directory that cannot be read are skipped.
pub async fn count(virtual_file_system: &VirtualFileSystem, task: TaskIdentifier) -> Option<usize> {
    let mut classes = Directory::open(virtual_file_system, task, Path::DEVICES)
        .await
        .ok()?;
    let mut count = 0;
    while let Ok(Some(class)) = classes.read().await {
        if is_dot(&class.name) {
            continue;
        }
        if class.kind != Kind::Directory {
            count += 1;
            continue;
        }
        let Some(path) = Path::DEVICES.join(class.name.as_str()) else {
            continue;
        };
        let Ok(mut devices) = Directory::open(virtual_file_system, task, path).await else {
            continue;
        };
        while let Ok(Some(device)) = devices.read().await {
            if !is_dot(&device.name) {
                count += 1;
            }
        }
        let _ = devices.close(virtual_file_system).await;
    }
    let _ = classes.close(virtual_file_system).await;
    Some(count)
}

fn is_dot(name: &str) -> bool {
    name == "." || name == ".."
}
