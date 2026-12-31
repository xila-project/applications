//! The files, the terminal and the clocks of a script.

use alloc::{borrow::ToOwned, vec::Vec};
use core::{
    future::{Future, poll_fn},
    ops::ControlFlow,
    pin::pin,
    task::Poll,
    time::Duration,
};
use embedded_io_async::Write;
use executable::ExecutableContext;
use file_system::{AccessFlags, Kind, Path, PathOwned};
use micropython::{ErrorNumber, Host, PathKind};
use stackful::suspend_on_cancellable;
use task::TaskIdentifier;
use virtual_file_system::File;

/// One `print` gives several short texts. Each write to the terminal can switch tasks.
const OUTPUT_SIZE: usize = 128;

/// The request to stop the program, for example with Control+C.
#[derive(Clone, Copy)]
pub(crate) struct Stop {
    pub(crate) manager: &'static task::Manager,
    pub(crate) task: TaskIdentifier,
}

impl Stop {
    pub(crate) fn requested(self) -> bool {
        self.manager.termination_requested(self.task)
    }

    /// Wait for `future`. The result is `None` if a stop request comes first.
    pub(crate) async fn or<T>(self, future: impl Future<Output = T>) -> Option<T> {
        let mut future = pin!(future);
        // A stop signal wakes the task.
        poll_fn(|context| match future.as_mut().poll(context) {
            Poll::Ready(value) => Poll::Ready(Some(value)),
            Poll::Pending if self.requested() => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        })
        .await
    }
}

pub(crate) struct ScriptHost {
    context: &'static ExecutableContext,
    stop: Stop,
    /// The current directory of the program.
    directory: Option<PathOwned>,
    input: File<'static>,
    output: File<'static>,
    pending: Vec<u8>,
    /// The output gave an error, for example because its reader is gone.
    pub(crate) closed: bool,
    source: Option<File<'static>>,
}

impl ScriptHost {
    pub(crate) fn new(
        context: &'static ExecutableContext,
        stop: Stop,
        input: File<'static>,
        output: File<'static>,
    ) -> Self {
        let directory = context
            .task_manager
            .get_environment_variable(stop.task, "Current_directory")
            .ok()
            .map(|variable| Path::from_str(variable.get_value()).to_owned());
        Self {
            context,
            stop,
            directory,
            input,
            output,
            pending: Vec::with_capacity(OUTPUT_SIZE),
            closed: false,
            source: None,
        }
    }

    pub(crate) fn flush(&mut self) {
        if !self.pending.is_empty() {
            let written = self.stop.or(self.output.write_all(&self.pending));
            self.closed |= matches!(suspend_on_cancellable(written), Some(Err(_)));
            self.pending.clear();
        }
    }

    fn resolve(&self, path: &str) -> Option<PathOwned> {
        let path = Path::from_str(path);
        match &self.directory {
            Some(directory) if !path.is_absolute() => directory.clone().join(path),
            _ => Some(path.to_owned()),
        }
    }
}

/// The number of Linux for an error.
fn number(error: io_error::Kind) -> ErrorNumber {
    match error {
        io_error::Kind::NotFound => ErrorNumber::NOT_FOUND,
        io_error::Kind::PermissionDenied => ErrorNumber(13),
        _ => ErrorNumber::INPUT_OUTPUT,
    }
}

impl Host for ScriptHost {
    fn write(&mut self, text: &[u8]) {
        for part in text.chunks(OUTPUT_SIZE) {
            if self.pending.len() + part.len() > OUTPUT_SIZE {
                self.flush();
            }
            self.pending.extend_from_slice(part);
        }
        // `report` writes an empty text to send the output before the traceback.
        if text.is_empty() || self.pending.last() == Some(&b'\n') {
            self.flush();
        }
    }

    fn read_input(&mut self) -> Option<u8> {
        self.flush();
        let mut byte = [0];
        let read = self.stop.or(self.input.read(&mut byte));
        let count = suspend_on_cancellable(read)?.unwrap_or(0);
        (count != 0).then_some(byte[0])
    }

    fn path_kind(&mut self, path: &str) -> PathKind {
        let Some(path) = self.resolve(path) else {
            return PathKind::Missing;
        };
        let (files, task) = (self.context.virtual_file_system, self.stop.task);
        match suspend_on_cancellable(
            async move { files.get_statistics_for_task(task, &path).await },
        ) {
            Ok(statistics) if statistics.kind == Kind::Directory => PathKind::Directory,
            Ok(_) => PathKind::File,
            Err(_) => PathKind::Missing,
        }
    }

    fn open(&mut self, path: &str) -> Result<(), ErrorNumber> {
        let path = self.resolve(path).ok_or(ErrorNumber::NOT_FOUND)?;
        let (files, task) = (self.context.virtual_file_system, self.stop.task);
        let file = suspend_on_cancellable(async move {
            files.open(&path, AccessFlags::Read.into(), task).await
        });
        self.source = Some(file.map_err(number)?);
        Ok(())
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<usize, ErrorNumber> {
        let file = self.source.as_mut().ok_or(ErrorNumber::INPUT_OUTPUT)?;
        suspend_on_cancellable(self.stop.or(file.read(buffer)))
            .map_or(Err(ErrorNumber::INPUT_OUTPUT), |read| read.map_err(number))
    }

    fn close(&mut self) {
        if let Some(file) = self.source.take() {
            let _ = suspend_on_cancellable(file.close(self.context.virtual_file_system));
        }
    }

    fn monotonic(&mut self) -> u64 {
        self.context.time_manager.monotonic_now().as_micros() as u64
    }

    fn wall_clock(&mut self) -> Option<u64> {
        let seconds = self.context.time_manager.realtime_seconds().ok()?;
        u64::try_from(seconds).ok()
    }

    fn sleep(&mut self, microseconds: u32) {
        self.flush();
        suspend_on_cancellable(task::sleep(Duration::from_micros(microseconds.into())));
    }

    fn poll(&mut self) -> ControlFlow<()> {
        suspend_on_cancellable(task::yield_now());
        if self.closed || self.stop.requested() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    }
}
