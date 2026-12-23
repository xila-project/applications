extern crate std;

use super::set_permissions;
use file_system::{Path, Permissions};
use virtual_file_system::File;

testing_support::instantiate_global_allocator!();

/// Core only tries the file system lock for a change through an open file.
#[task::test]
async fn the_mode_is_set_after_another_task_releases_the_file_system_lock() {
    let standard = testing::initialize(false, false).await;
    let file_system = standard.context.virtual_file_system;
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let path = Path::from_str("/staging");
    File::write_to_path(file_system, task, path, b"")
        .await
        .unwrap();
    let mut file = File::open(
        file_system,
        task,
        path,
        file_system::AccessFlags::Write.into(),
    )
    .await
    .unwrap();

    let (_, result) = embassy_futures::join::join(
        file_system.hold_namespace_lock(task::sleep(core::time::Duration::from_millis(30))),
        set_permissions(&mut file, Permissions::from_octal(0o600).unwrap()),
    )
    .await;

    assert_eq!(result, Ok(()));
    file.close(file_system).await.unwrap();
}
