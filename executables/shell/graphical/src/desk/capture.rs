//! Each open has its own ring. A duplicate shares only that opening's ring.
//! A full pipe could block a synchronous writer on the desk's own executor.

use alloc::{boxed::Box, collections::VecDeque, vec};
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

const CAPACITY: usize = 1024;
const PATH: &str = "/devices/desk_standard_error";

type Ring = Mutex<CriticalSectionRawMutex, RefCell<VecDeque<u8>>>;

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
        let mut buffer = VecDeque::new();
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
            buffer.extend(tail);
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
            bytes[..count].copy_from_slice(&buffer.make_contiguous()[..count]);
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

pub(super) fn append(mut file: File<'static>, message: &mut alloc::string::String) {
    let mut bytes = vec![0; CAPACITY];
    if let Ok(count) = file.as_synchronous_file_mut().read(&mut bytes)
        && count != 0
    {
        message.push('\n');
        message.push_str(&alloc::string::String::from_utf8_lossy(&bytes[..count]));
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use alloc::string::String;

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
        second.write(b"other").await.unwrap();
        inherited.write(b"end").await.unwrap();
        let mut message = String::new();
        append(first_reader, &mut message);
        assert_eq!(message, alloc::format!("\n{}end", "x".repeat(CAPACITY - 3)));
        assert_eq!(inherited.write(b"late").await.unwrap(), 4);
        message.clear();
        append(second_reader, &mut message);
        assert_eq!(message, "\nother");
    }
}
