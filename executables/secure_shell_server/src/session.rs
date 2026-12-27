//! The device node of a session: the standard streams of its shell.

use alloc::boxed::Box;
use core::{
    cell::RefCell,
    future::poll_fn,
    task::{Context as TaskContext, Poll},
};
use drivers_core::terminal::{RingBuffer, TerminalInputDevice, TerminalOutputDevice};
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    waitqueue::MultiWakerRegistration,
};
use portable_atomic_util::Arc;
use xila::{
    file_system::{
        BaseOperations, CharacterDevice, Context, ControlCommand, ControlCommandIdentifier,
        DirectBaseOperations, DirectCharacterDevice, MountOperations, Position, Size,
        character_device::IS_A_TERMINAL,
    },
    io_error::{Kind, Result},
    shared::AnyByLayout,
};

/// Bytes from the client that no program has read.
const INPUT_CAPACITY: usize = 256;
/// Bytes of the programs that the connection has not sent.
const OUTPUT_CAPACITY: usize = 1024;
/// Tasks that can wait for one direction of a session.
const WAITERS: usize = 4;

struct Queue<const N: usize> {
    bytes: RingBuffer<N>,
    /// The writer is gone: a reader gets the end of the stream.
    finished: bool,
    /// The reader is gone: a writer gets an error.
    abandoned: bool,
    waiters: MultiWakerRegistration<WAITERS>,
}

impl<const N: usize> Queue<N> {
    /// The bytes can have a password: overwrite them, also those that a program
    /// read.
    fn erase(&mut self) {
        self.bytes.clear();
        while self.bytes.push_byte(0) {}
        zeroize::optimization_barrier(&self.bytes);
        self.bytes.clear();
    }
}

/// A bounded byte queue between the connection and the programs of a session.
struct Stream<const N: usize>(Mutex<CriticalSectionRawMutex, RefCell<Queue<N>>>);

impl<const N: usize> Stream<N> {
    fn new() -> Self {
        Self(Mutex::new(RefCell::new(Queue {
            bytes: RingBuffer::new(),
            finished: false,
            abandoned: false,
            waiters: MultiWakerRegistration::new(),
        })))
    }

    fn with<R>(&self, operation: impl FnOnce(&mut Queue<N>) -> R) -> R {
        self.0.lock(|queue| operation(&mut queue.borrow_mut()))
    }

    fn poll_read(&self, task: &TaskContext<'_>, buffer: &mut [u8]) -> Poll<usize> {
        self.with(|queue| {
            let count = queue.bytes.pop_slice(buffer);
            if count > 0 {
                queue.waiters.wake();
            } else if !queue.finished && !buffer.is_empty() {
                queue.waiters.register(task.waker());
                return Poll::Pending;
            }
            Poll::Ready(count)
        })
    }

    fn poll_write(&self, task: &TaskContext<'_>, buffer: &[u8]) -> Poll<Result<usize>> {
        self.with(|queue| {
            if queue.abandoned || queue.finished {
                return Poll::Ready(Err(Kind::BrokenPipe));
            }
            let count = queue.bytes.push_slice(buffer);
            if count > 0 {
                queue.waiters.wake();
            } else if !buffer.is_empty() {
                queue.waiters.register(task.waker());
                return Poll::Pending;
            }
            Poll::Ready(Ok(count))
        })
    }

    fn finish(&self) {
        self.with(|queue| {
            queue.finished = true;
            queue.waiters.wake();
        });
    }

    /// The connection ended.
    fn abandon(&self) {
        self.with(|queue| {
            queue.abandoned = true;
            queue.finished = true;
            queue.erase();
            queue.waiters.wake();
        });
    }
}

struct Input(Arc<Stream<INPUT_CAPACITY>>);
struct Output(Arc<Stream<OUTPUT_CAPACITY>>);

macro_rules! implement_direct_device {
    ($type:ty, $read:expr, $write:expr) => {
        impl DirectBaseOperations for $type {
            fn read(
                &self,
                task: &mut TaskContext<'_>,
                buffer: &mut [u8],
                _: Size,
            ) -> Poll<Result<usize>> {
                $read(self, task, buffer)
            }
            fn write(
                &self,
                task: &mut TaskContext<'_>,
                buffer: &[u8],
                _: Size,
            ) -> Poll<Result<usize>> {
                $write(self, task, buffer)
            }
        }
        impl MountOperations for $type {}
        impl DirectCharacterDevice for $type {}
    };
}

implement_direct_device!(
    Input,
    |this: &Input, task: &mut TaskContext<'_>, buffer: &mut [u8]| this
        .0
        .poll_read(task, buffer)
        .map(Ok),
    |_: &Input, _: &mut TaskContext<'_>, _: &[u8]| Poll::Ready(Err(Kind::Unsupported))
);
implement_direct_device!(
    Output,
    |_: &Output, _: &mut TaskContext<'_>, _: &mut [u8]| Poll::Ready(Err(Kind::Unsupported)),
    |this: &Output, task: &mut TaskContext<'_>, buffer: &[u8]| this.0.poll_write(task, buffer)
);

enum Discipline {
    /// The client asked for a terminal.
    Terminal {
        // On the heap: a session without a terminal does not need its editor.
        input: Box<TerminalInputDevice<Input, Output>>,
        output: TerminalOutputDevice<Output>,
    },
    /// The client runs a command: the bytes do not change.
    Raw { input: Input, output: Output },
}

/// One session. A program that keeps the device open keeps its own session, and
/// never gets the input of a later one.
pub(crate) struct Session {
    input: Arc<Stream<INPUT_CAPACITY>>,
    output: Arc<Stream<OUTPUT_CAPACITY>>,
    discipline: Discipline,
}

/// Where Control+C of a terminal goes. It lives as long as the server.
#[cfg(feature = "terminal-interrupt")]
pub(crate) type Interrupt = drivers_core::terminal::TerminalInterrupt;

impl Session {
    pub(crate) fn new(
        terminal: bool,
        #[cfg(feature = "terminal-interrupt")] (interrupt, manager): (
            &'static Interrupt,
            &'static xila::task::Manager,
        ),
    ) -> Self {
        let input = Arc::new(Stream::new());
        let output = Arc::new(Stream::new());
        let discipline = if terminal {
            #[cfg_attr(not(feature = "terminal-interrupt"), expect(unused_mut))]
            let mut device = TerminalInputDevice::new(Input(input.clone()), Output(output.clone()));
            #[cfg(feature = "terminal-interrupt")]
            {
                device.enable_interrupts(interrupt, manager);
                interrupt.set_canonical(true);
            }
            Discipline::Terminal {
                input: Box::new(device),
                output: TerminalOutputDevice::new(Output(output.clone())),
            }
        } else {
            Discipline::Raw {
                input: Input(input.clone()),
                output: Output(output.clone()),
            }
        };
        Self {
            input,
            output,
            discipline,
        }
    }

    pub(crate) const fn is_terminal(&self) -> bool {
        matches!(self.discipline, Discipline::Terminal { .. })
    }

    /// Give bytes of the client to the programs. Wait while the queue is full.
    pub(crate) async fn send_input(&self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let count = poll_fn(|task| self.input.poll_write(task, bytes)).await?;
            bytes = &bytes[count..];
        }
        Ok(())
    }

    /// The user interrupted the program: its input must not start a command.
    #[cfg(feature = "terminal-interrupt")]
    pub(crate) fn discard_input(&self) {
        self.input.with(Queue::erase);
    }

    /// Take bytes of the programs for the client. Zero is the end of the output.
    pub(crate) async fn receive_output(&self, buffer: &mut [u8]) -> usize {
        poll_fn(|task| self.output.poll_read(task, buffer)).await
    }

    /// The client sends no more input.
    pub(crate) fn finish_input(&self) {
        self.input.finish();
    }

    /// The shell ended: the client gets the bytes that remain.
    pub(crate) fn finish_output(&self) {
        self.output.finish();
    }

    /// The connection ended.
    pub(crate) fn hang_up(&self) {
        self.input.abandon();
        self.output.abandon();
    }

    fn input_device(&self) -> &dyn DirectCharacterDevice {
        match &self.discipline {
            Discipline::Terminal { input, .. } => input.as_ref(),
            Discipline::Raw { input, .. } => input,
        }
    }

    fn output_device(&self) -> &dyn DirectCharacterDevice {
        match &self.discipline {
            Discipline::Terminal { output, .. } => output,
            Discipline::Raw { output, .. } => output,
        }
    }
}

/// The device node of one connection slot. Only root can open it: the server
/// opens it for the shell before the shell gets the identity of the user.
pub(crate) struct SessionDevice(Mutex<CriticalSectionRawMutex, RefCell<Option<Arc<Session>>>>);

impl SessionDevice {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(RefCell::new(None)))
    }

    /// Set the session of the next `open`.
    pub(crate) fn select(&self, session: Option<Arc<Session>>) {
        let previous = self
            .0
            .lock(|current| core::mem::replace(&mut *current.borrow_mut(), session));
        // Drop it outside of the critical section.
        drop(previous);
    }
}

struct OpenSession(Arc<Session>);

fn session(context: &Context) -> Result<&Session> {
    context
        .get_private_data_of_type::<OpenSession>()
        .map(|open| &*open.0)
        .ok_or(Kind::BadDescriptor)
}

impl BaseOperations for SessionDevice {
    fn open(&self, context: &mut Context) -> Result<()> {
        let session = self
            .0
            .lock(|session| session.borrow().clone())
            .ok_or(Kind::NotConnected)?;
        context.set_private_data(Box::new(OpenSession(session)));
        Ok(())
    }

    fn clone_context(&self, context: &Context) -> Result<Context> {
        let open = context
            .get_private_data_of_type::<OpenSession>()
            .ok_or(Kind::BadDescriptor)?;
        Ok(Context::new(Some(OpenSession(open.0.clone()))))
    }

    fn close(&self, context: &mut Context) -> Result<()> {
        context.take_private_data();
        Ok(())
    }

    fn read(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        buffer: &mut [u8],
        position: Size,
    ) -> Poll<Result<usize>> {
        session(context)?
            .input_device()
            .read(task, buffer, position)
    }

    fn write(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        buffer: &[u8],
        position: Size,
    ) -> Poll<Result<usize>> {
        session(context)?
            .output_device()
            .write(task, buffer, position)
    }

    fn control(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        let session = session(context)?;
        if !session.is_terminal() {
            return Poll::Ready(Err(Kind::Unsupported));
        }
        if command == IS_A_TERMINAL::IDENTIFIER {
            *IS_A_TERMINAL::cast_output(output)? = 1;
            return Poll::Ready(Ok(()));
        }
        session.input_device().control(task, command, input, output)
    }

    fn set_position(&self, _: &mut Context, _: Size, _: &Position) -> Result<Size> {
        Err(Kind::Unsupported)
    }
}
impl MountOperations for SessionDevice {}
impl CharacterDevice for SessionDevice {}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn the_end_of_a_session_overwrites_its_bytes() {
        let stream = Stream::<16>::new();
        let task = TaskContext::from_waker(core::task::Waker::noop());
        assert_eq!(stream.poll_write(&task, b"a password"), Poll::Ready(Ok(10)));
        // The bytes that a program read stay in the queue until then.
        assert_eq!(stream.poll_read(&task, &mut [0; 5]), Poll::Ready(5));
        stream.abandon();
        let bytes = stream.with(|queue| format!("{:?}", queue.bytes));
        assert_eq!(bytes, format!("{:?}", RingBuffer::<16>::new()));
    }
}
