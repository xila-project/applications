use core::{
    cell::RefCell,
    task::{Context as TaskContext, Poll},
};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use portable_atomic::Ordering;
use portable_atomic_util::Arc;
use xila::io_error::{Kind, Result};
use xila::{
    file_system::{
        BaseOperations, CharacterDevice, Context, ControlCommand, ControlCommandIdentifier,
        MountOperations, Operation, Position, Size, Waiter,
        character_device::{GET_TERMINAL_ATTRIBUTES, IS_A_TERMINAL, SET_TERMINAL_ATTRIBUTES},
    },
    shared::AnyByLayout,
};

use crate::terminal::Terminal;

// Private control queried by the command-line shell. The kind byte comes
// from the device kind registry, not from a literal
// (xila-project/applications#466).
xila::file_system::define_command!(
    REQUIRES_FULL_LINE_REDRAW,
    Read,
    device::kind::TERMINAL,
    0x80,
    (),
    ()
);

fn map_error(error: crate::Error) -> Kind {
    match error {
        // A contended try-lock: the caller can wait and retry.
        crate::Error::WouldBlock => Kind::WouldBlock,
        _ => Kind::InputOutput,
    }
}

#[derive(Default)]
struct DeviceWaiters {
    input: Waiter,
    graphics: Waiter,
}

impl Terminal {
    fn poll_graphics<T>(
        &self,
        context: &mut Context,
        task: &TaskContext<'_>,
        mut operation: impl FnMut() -> Result<T>,
    ) -> Poll<Result<T>> {
        let result = operation();
        if !matches!(result, Err(Kind::WouldBlock)) {
            return Poll::Ready(result);
        }
        let waiters = context
            .get_private_data_mutable_of_type::<DeviceWaiters>()
            .ok_or(Kind::BadDescriptor)?;
        self.graphics_waiters
            .register(&mut waiters.graphics, task.waker())?;
        match operation() {
            Err(Kind::WouldBlock) if self.input_closed.load(Ordering::Acquire) => {
                Poll::Ready(Err(Kind::BrokenPipe))
            }
            Err(Kind::WouldBlock) => Poll::Pending,
            result => Poll::Ready(result),
        }
    }
}

/// The device node of one terminal.
///
/// The node must be `'static`, so each launch leaks one. It holds the terminal
/// only until [`TerminalDevice::release`]. A program that keeps the device open
/// after that gets the end of the input, and its writes fail.
pub(crate) struct TerminalDevice {
    terminal: Mutex<CriticalSectionRawMutex, RefCell<Option<Arc<Terminal>>>>,
}

impl TerminalDevice {
    pub fn new(terminal: Arc<Terminal>) -> Self {
        Self {
            terminal: Mutex::new(RefCell::new(Some(terminal))),
        }
    }

    /// The terminal stays alive as long as a call uses it.
    fn terminal(&self) -> Option<Arc<Terminal>> {
        self.terminal.lock(|terminal| terminal.borrow().clone())
    }

    /// Free the terminal. Call this after [`Terminal::shut_down`].
    pub fn release(&self) {
        let terminal = self.terminal.lock(|terminal| terminal.borrow_mut().take());
        // Drop it outside of the critical section.
        drop(terminal);
    }
}

impl BaseOperations for TerminalDevice {
    fn open(&self, context: &mut Context) -> Result<()> {
        context.set_private_data(alloc::boxed::Box::new(DeviceWaiters::default()));
        Ok(())
    }
    fn clone_context(&self, context: &Context) -> Result<Context> {
        context
            .get_private_data_of_type::<DeviceWaiters>()
            .ok_or(Kind::BadDescriptor)?;
        Ok(Context::new(Some(DeviceWaiters::default())))
    }
    fn close(&self, context: &mut Context) -> Result<()> {
        // The wait queues are gone with a released terminal.
        if let Some(terminal) = self.terminal()
            && let Some(waiters) = context.get_private_data_mutable_of_type::<DeviceWaiters>()
        {
            terminal.input_waiters.cancel(&mut waiters.input);
            terminal.graphics_waiters.cancel(&mut waiters.graphics);
        }
        context.take_private_data();
        Ok(())
    }
    fn cancel_operation(&self, context: &mut Context, operation: Operation) {
        if let Some(terminal) = self.terminal()
            && let Some(waiters) = context.get_private_data_mutable_of_type::<DeviceWaiters>()
        {
            match operation {
                Operation::Read => terminal.input_waiters.cancel(&mut waiters.input),
                Operation::Write | Operation::Control => {
                    terminal.graphics_waiters.cancel(&mut waiters.graphics);
                }
                _ => {}
            }
        }
    }
    fn read(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        match self.terminal() {
            Some(terminal) => terminal.poll_read(context, task, buffer),
            None => Poll::Ready(Ok(0)),
        }
    }
    fn write(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        let Some(terminal) = self.terminal() else {
            return Poll::Ready(Err(Kind::BrokenPipe));
        };
        terminal.poll_graphics(context, task, || {
            terminal.print(buffer).map_err(map_error)?;
            Ok(buffer.len())
        })
    }
    fn control(
        &self,
        context: &mut Context,
        task: &mut TaskContext<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        match command {
            IS_A_TERMINAL::IDENTIFIER => Poll::Ready(
                IS_A_TERMINAL::cast_output(output).map(|is_a_terminal| *is_a_terminal = 1),
            ),
            REQUIRES_FULL_LINE_REDRAW::IDENTIFIER => Poll::Ready(Ok(())),
            GET_TERMINAL_ATTRIBUTES::IDENTIFIER | SET_TERMINAL_ATTRIBUTES::IDENTIFIER => {
                match self.terminal() {
                    Some(terminal) => terminal.poll_control(context, task, command, input, output),
                    None => Poll::Ready(Err(Kind::BrokenPipe)),
                }
            }
            _ => Poll::Ready(Err(Kind::Unsupported)),
        }
    }
    fn set_position(&self, _: &mut Context, _: Size, _: &Position) -> Result<Size> {
        Err(Kind::Unsupported)
    }
}
impl MountOperations for TerminalDevice {}
impl CharacterDevice for TerminalDevice {}

impl Terminal {
    fn poll_read(
        &self,
        context: &mut Context,
        task: &TaskContext<'_>,
        buffer: &mut [u8],
    ) -> Poll<Result<usize>> {
        let waiters = context
            .get_private_data_mutable_of_type::<DeviceWaiters>()
            .ok_or(Kind::BadDescriptor)?;
        if buffer.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let mut read = || {
            let closed = self.input_closed.load(Ordering::Acquire);
            match self.read_input(buffer) {
                Ok(count) if count != 0 || closed => Poll::Ready(Ok(count)),
                Err(crate::Error::WouldBlock) if closed => Poll::Ready(Ok(0)),
                Ok(_) | Err(crate::Error::WouldBlock) => Poll::Pending,
                Err(error) => Poll::Ready(Err(map_error(error))),
            }
        };
        let result = read();
        if result.is_ready() {
            return result;
        }
        self.input_waiters
            .register(&mut waiters.input, task.waker())?;
        read()
    }

    fn poll_control(
        &self,
        context: &mut Context,
        task: &TaskContext<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        self.poll_graphics(context, task, || match command {
            GET_TERMINAL_ATTRIBUTES::IDENTIFIER => {
                *GET_TERMINAL_ATTRIBUTES::cast_output(output)? =
                    self.terminal_attributes().map_err(map_error)?;
                Ok(())
            }
            SET_TERMINAL_ATTRIBUTES::IDENTIFIER => {
                let attributes = *SET_TERMINAL_ATTRIBUTES::cast_input(input)?;
                if !attributes.has_only_known_flags() {
                    return Err(Kind::InvalidArgument);
                }
                self.set_terminal_attributes(attributes).map_err(map_error)
            }
            _ => Err(Kind::Unsupported),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command carries the registered terminal kind byte, and its
    /// declaration reads that byte from the `device::kind` registry instead
    /// of repeating a literal kind byte (xila-project/applications#466).
    #[test]
    fn full_line_redraw_command_uses_the_kind_registry() {
        assert_eq!(
            REQUIRES_FULL_LINE_REDRAW::IDENTIFIER.get_kind(),
            device::kind::TERMINAL
        );
        let source = include_str!("device.rs");
        let start = source
            .find("define_command!")
            .expect("the REQUIRES_FULL_LINE_REDRAW declaration");
        let end = source[start..]
            .find(");")
            .map(|offset| start + offset)
            .unwrap_or(source.len());
        let declaration = &source[start..end];
        assert!(
            declaration.contains("device::kind::TERMINAL"),
            "the command kind must come from the device::kind registry, not a literal: {declaration}"
        );
    }
}
