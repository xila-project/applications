extern crate std;

use super::{ConsoleInput, set_permissions};
use file_system::{Path, Permissions};
use virtual_file_system::File;
use zeroize::Zeroizing;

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

/// The memory of a session goes back to the allocator with no private data.
#[test]
fn the_end_of_a_session_overwrites_the_input() {
    let mut input = core::mem::MaybeUninit::new(ConsoleInput {
        bytes: Zeroizing::new([b'x'; 64]),
        pending: 0..64,
    });
    let pointer = input.as_mut_ptr();
    // SAFETY: the value is initialized and dropped one time. Its memory stays
    // valid, and the bytes of the array have no destructor of their own.
    let bytes = unsafe {
        pointer.drop_in_place();
        (&raw const (*pointer).bytes).cast::<[u8; 64]>().read()
    };
    assert_eq!(bytes, [0; 64]);
}
