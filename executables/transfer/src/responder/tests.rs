extern crate std;

use super::{ConsoleInput, erase_line, serve, set_permissions};
use console_protocol::{LineDecoder, MAXIMUM_LINE, Message, VERSION, encode_frame};
use core::cell::Cell;
use executable::Standard;
use file_system::{AccessFlags, CreateFlags, Flags, Path, Permissions};
use std::format;
use virtual_file_system::File;
use zeroize::Zeroizing;

std::thread_local! {
    /// Calls of [`erase_line`] in this test.
    pub(super) static ERASED_LINES: Cell<usize> = const { Cell::new(0) };
}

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
    fn overwrites_at_its_end(_: &impl zeroize::ZeroizeOnDrop) {}

    let input = ConsoleInput {
        bytes: Zeroizing::new([b'x'; 64]),
        pending: 0..64,
    };
    overwrites_at_its_end(&input.bytes);
}

/// A password can be in the bytes of this read and of the one before.
#[test]
fn only_the_bytes_that_wait_for_the_decoder_stay_in_the_input() {
    let mut input = ConsoleInput {
        bytes: Zeroizing::new([b'x'; 64]),
        pending: 10..12,
    };
    input.erase_used();
    let mut expected = [0; 64];
    expected[10..12].fill(b'x');
    assert_eq!(*input.bytes, expected);
}

#[test]
fn a_line_is_overwritten_in_the_decoder_and_in_the_input() {
    let mut decoder = LineDecoder::new();
    for byte in *b"a part of a line" {
        assert_eq!(decoder.push(byte), None);
    }
    let mut input = ConsoleInput {
        bytes: Zeroizing::new([b'x'; 64]),
        pending: 0..0,
    };
    erase_line(&mut decoder, &mut input);
    assert_eq!(decoder.partial_line(), b"");
    assert_eq!(*input.bytes, [0; 64]);
}

/// Before the sign-in, each line can have a password: also text and a damaged frame.
#[task::test]
async fn a_locked_session_overwrites_each_line() {
    let context = testing::initialize(false, false).await.context;
    let file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let mut line = [0; MAXIMUM_LINE];
    let hello = Message::Hello {
        minimum_version: VERSION,
        maximum_version: VERSION,
    };
    let length = encode_frame(1, &hello, &mut line).unwrap();
    let hello = std::str::from_utf8(&line[..length - 1]).unwrap();
    let input = format!("text\n~XCdamaged\n{hello}\n");
    File::write_to_path(file_system, task, "/lines", input.as_bytes())
        .await
        .unwrap();
    let flags = Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None);
    let mut standard = Standard::new(
        context,
        File::open(file_system, task, "/lines", AccessFlags::Read.into())
            .await
            .unwrap(),
        File::open(file_system, task, "/answers", flags)
            .await
            .unwrap(),
        File::open(file_system, task, "/errors", flags)
            .await
            .unwrap(),
    );
    ERASED_LINES.set(0);
    assert_eq!(serve(&mut standard, task, Some(hello)).await, Ok(()));
    // The frame of the login shell, then the three lines.
    assert_eq!(ERASED_LINES.get(), 4);
}
