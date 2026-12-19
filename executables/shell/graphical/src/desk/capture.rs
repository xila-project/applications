//! Each open has its own ring. A duplicate shares only that opening's ring.
//! A full pipe could block a synchronous writer on the desk's own executor.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{
    cell::RefCell,
    task::{Context as TaskContext, Poll},
};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use portable_atomic_util::{Arc, Weak};
use xila::{
    file_system::{
        AccessFlags, BaseOperations, CharacterDevice, Context, ControlCommand,
        ControlCommandIdentifier, MountOperations, Size,
    },
    io_error::{Kind, Result},
    shared::AnyByLayout,
    task::TaskIdentifier,
    virtual_file_system::{File, ItemStatic, VirtualFileSystem},
};

/// The dialog shows a few lines. Each running application holds one ring, and
/// a failure copies its text to the dialog.
const CAPACITY: usize = 256;
const PATH: &str = "/devices/desk_standard_error";

type Ring = Mutex<CriticalSectionRawMutex, RefCell<Vec<u8>>>;

struct Capture;

impl MountOperations for Capture {}
impl CharacterDevice for Capture {}

// Verify the opened device before giving the handle to an application.
// The device directory is writable by other users.
xila::file_system::define_command!(START_CAPTURE, Write, device::kind::TERMINAL, 0x81, (), ());

fn writer(context: &Context) -> Result<&Weak<Ring>> {
    context
        .get_private_data_of_type()
        .ok_or(Kind::BadDescriptor)
}

impl BaseOperations for Capture {
    fn control(
        &self,
        context: &mut Context,
        _: &mut TaskContext<'_>,
        command: ControlCommandIdentifier,
        _: &AnyByLayout,
        _: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        if command != START_CAPTURE::IDENTIFIER || context.get_private_data().is_some() {
            return Poll::Ready(Err(Kind::Unsupported));
        }
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(CAPACITY)
            .map_err(|_| Kind::OutOfMemory)?;
        context.set_private_data(Box::new(Arc::new(Ring::new(RefCell::new(buffer)))));
        Poll::Ready(Ok(()))
    }

    fn clone_context(&self, context: &Context) -> Result<Context> {
        // The desk keeps the only reader. A child that inherits standard
        // error must not keep the buffer alive after the application exits.
        let writer = match context.get_private_data_of_type::<Arc<Ring>>() {
            Some(reader) => Arc::downgrade(reader),
            None => writer(context)?.clone(),
        };
        Ok(Context::new(Some(writer)))
    }

    fn write(
        &self,
        context: &mut Context,
        _: &mut TaskContext<'_>,
        bytes: &[u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        let Some(ring) = writer(context)?.upgrade() else {
            return Poll::Ready(Ok(bytes.len()));
        };
        let tail = &bytes[bytes.len().saturating_sub(CAPACITY)..];
        ring.lock(|buffer| {
            let mut buffer = buffer.borrow_mut();
            let discard = (buffer.len() + tail.len()).saturating_sub(CAPACITY);
            buffer.drain(..discard);
            buffer.extend_from_slice(tail);
        });
        Poll::Ready(Ok(bytes.len()))
    }

    fn read(
        &self,
        context: &mut Context,
        _: &mut TaskContext<'_>,
        bytes: &mut [u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        let ring = context
            .get_private_data_of_type::<Arc<Ring>>()
            .ok_or(Kind::BadDescriptor)?;
        let count = ring.lock(|buffer| {
            let mut buffer = buffer.borrow_mut();
            let count = bytes.len().min(buffer.len());
            bytes[..count].copy_from_slice(&buffer[..count]);
            buffer.drain(..count);
            count
        });
        Poll::Ready(Ok(count))
    }
}

pub(super) async fn open(
    file_system: &'static VirtualFileSystem,
    task: TaskIdentifier,
) -> Result<(File<'static>, File<'static>)> {
    match file_system
        .mount_static(task, PATH, ItemStatic::CharacterDevice(&Capture))
        .await
    {
        Ok(()) | Err(Kind::AlreadyExists) => {}
        Err(error) => return Err(error),
    }
    let mut file = file_system
        .open_with_lookup(&PATH, AccessFlags::READ_WRITE.into(), task, false)
        .await?;
    file.as_synchronous_file_mut().control(START_CAPTURE, &())?;
    Ok((file.duplicate().await?, file))
}

/// Read the captured tail of standard error into a buffer that has `spare`
/// more bytes of capacity. Invalid UTF-8 becomes question marks.
pub(super) fn read_tail(mut file: File<'static>, spare: usize) -> String {
    let mut bytes = Vec::with_capacity(CAPACITY + spare);
    bytes.resize(CAPACITY, 0);
    let count = file.as_synchronous_file_mut().read(&mut bytes).unwrap_or(0);
    bytes.truncate(count);
    // Replace in place: a lossy conversion would copy the text.
    let mut start = 0;
    while let Err(error) = core::str::from_utf8(&bytes[start..]) {
        let invalid = start + error.valid_up_to();
        start = error
            .error_len()
            .map_or(bytes.len(), |length| invalid + length);
        bytes[invalid..start].fill(b'?');
    }
    String::from_utf8(bytes).unwrap_or_default()
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use alloc::vec;

    #[task::test]
    async fn concurrent_launches_keep_independent_tails() {
        let standard = testing::initialize(false, false).await;
        let context = standard.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let (mut first, first_reader) = open(context.virtual_file_system, task).await.unwrap();
        let (mut second, second_reader) = open(context.virtual_file_system, task).await.unwrap();

        let mut inherited = first.duplicate().await.unwrap();
        let oversized = vec![b'x'; CAPACITY * 3];
        assert_eq!(first.write(&oversized).await.unwrap(), oversized.len());
        second.write(b"oth\xffer\xc3").await.unwrap();
        inherited.write(b"end").await.unwrap();
        assert_eq!(
            read_tail(first_reader, 0),
            alloc::format!("{}end", "x".repeat(CAPACITY - 3))
        );
        assert_eq!(inherited.write(b"late").await.unwrap(), 4);
        assert_eq!(read_tail(second_reader, 0), "oth?er?");
    }

    #[task::test]
    async fn tail_replaces_a_character_cut_at_the_start() {
        let standard = testing::initialize(false, false).await;
        let context = standard.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let (mut writer, reader) = open(context.virtual_file_system, task).await.unwrap();

        // The ring keeps the newest bytes, so it cuts the two-byte "é" after its first byte.
        writer.write("é".as_bytes()).await.unwrap();
        let filler = vec![b'y'; CAPACITY - 3];
        writer.write(&filler).await.unwrap();
        writer.write("é".as_bytes()).await.unwrap();
        assert_eq!(
            read_tail(reader, 0),
            alloc::format!("?{}é", "y".repeat(CAPACITY - 3))
        );
    }
}
