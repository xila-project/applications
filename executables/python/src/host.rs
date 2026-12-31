//! The files, the terminal and the clocks of a script.

use alloc::{borrow::ToOwned, boxed::Box, vec::Vec};
use core::{
    future::{Future, poll_fn},
    pin::pin,
    task::Poll,
    time::Duration,
};
use embedded_io_async::Write;
use executable::ExecutableContext;
use file_system::{AccessFlags, Flags, Kind, Path, PathOwned};
#[cfg(feature = "files")]
use file_system::{CreateFlags, Position, StateFlags};
use io_error::PosixErrno;
#[cfg(feature = "files")]
use micropython::SeekFrom;
use micropython::{
    Control, ErrorNumber, FileNumber, Files, Host, Input, OpenMode, PathKind, Status,
};
use stackful::suspend_on_cancellable;
use task::TaskIdentifier;
#[cfg(feature = "files")]
use virtual_file_system::Directory;
use virtual_file_system::{File, VirtualFileSystem};

/// The files and directories that can be open at the same time. `import` and `os.listdir` need one
/// for a short time.
const MAXIMUM_OPEN: usize = if cfg!(feature = "files") { 8 } else { 1 };

const BAD_FILE: ErrorNumber = ErrorNumber(9);
const TOO_MANY_OPEN: ErrorNumber = ErrorNumber(24);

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

    /// Wait for `future`. The result is `None` after a stop request, also if `future` is ready: the
    /// terminal ends its read at Control+C, and this is not the end of the input.
    pub(crate) async fn or<T>(self, future: impl Future<Output = T>) -> Option<T> {
        let mut future = pin!(future);
        // A stop signal wakes the task.
        poll_fn(|context| {
            let result = future.as_mut().poll(context);
            if self.requested() {
                Poll::Ready(None)
            } else {
                result.map(Some)
            }
        })
        .await
    }
}

/// A `FileNumber` is the index of one of them in `ScriptHost::open`.
enum Open {
    File(File<'static>),
    #[cfg(feature = "files")]
    Directory(Directory<'static>),
}

pub(crate) struct ScriptHost {
    context: &'static ExecutableContext,
    stop: Stop,
    /// The base of relative paths.
    directory: Option<PathOwned>,
    input: File<'static>,
    output: File<'static>,
    pending: Vec<u8>,
    /// The output gave an error, for example because its reader is gone.
    pub(crate) closed: bool,
    /// The files of `import` and of the script. The drop closes those that the script left open.
    open: [Option<Box<Open>>; MAXIMUM_OPEN],
}

impl ScriptHost {
    pub(crate) fn new(
        context: &'static ExecutableContext,
        stop: Stop,
        input: File<'static>,
        output: File<'static>,
        directory: Option<PathOwned>,
    ) -> Self {
        let directory = directory.or_else(|| {
            context
                .task_manager
                .get_environment_variable(stop.task, "Current_directory")
                .ok()
                .map(|variable| Path::from_str(variable.get_value()).to_owned())
        });
        Self {
            context,
            stop,
            directory,
            input,
            output,
            pending: Vec::with_capacity(OUTPUT_SIZE),
            closed: false,
            open: [const { None }; MAXIMUM_OPEN],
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
            // Linux finds no file with an empty path.
            _ if path.is_empty() => None,
            Some(directory) if !path.is_absolute() => directory.clone().join(path),
            _ => Some(path.to_owned()),
        }
    }

    /// Run an operation on a path of the script. The task of the script gives the rights.
    fn with_path<T>(
        &self,
        path: &str,
        operation: impl AsyncFnOnce(
            &'static VirtualFileSystem,
            TaskIdentifier,
            PathOwned,
        ) -> io_error::Result<T>,
    ) -> Result<T, ErrorNumber> {
        let path = self.resolve(path).ok_or(ErrorNumber::NOT_FOUND)?;
        let files = self.context.virtual_file_system;
        suspend_on_cancellable(operation(files, self.stop.task, path)).map_err(number)
    }

    /// Find a free place before `open`, so that an error does not make or truncate a file.
    fn free_place(&self) -> Result<usize, ErrorNumber> {
        let place = self.open.iter().position(Option::is_none);
        place.ok_or(TOO_MANY_OPEN)
    }

    fn keep(&mut self, place: usize, open: Open) -> FileNumber {
        self.open[place] = Some(Box::new(open));
        FileNumber(place as u32)
    }

    fn file(&mut self, number: FileNumber) -> Result<&mut File<'static>, ErrorNumber> {
        match self.open.get_mut(number.0 as usize) {
            Some(Some(open)) => match &mut **open {
                Open::File(file) => Ok(file),
                #[cfg(feature = "files")]
                Open::Directory(_) => Err(BAD_FILE),
            },
            _ => Err(BAD_FILE),
        }
    }

    #[cfg(feature = "files")]
    fn remove(&self, path: &str, directory: bool) -> Result<(), ErrorNumber> {
        self.with_path(path, async |files, task, path| {
            let status = files.get_link_statistics_for_task(task, &path).await?;
            match (directory, status.kind) {
                (false, Kind::Directory) => Err(io_error::Kind::IsADirectory),
                (true, kind) if kind != Kind::Directory => Err(io_error::Kind::NotADirectory),
                _ => files.remove(task, &path).await,
            }
        })
    }
}

/// The number of Linux for an error.
fn number(error: io_error::Kind) -> ErrorNumber {
    ErrorNumber(match error.posix_errno() {
        PosixErrno::ENOENT => 2,
        PosixErrno::EACCES => 13,
        // An `import` needs no other number.
        _ if !cfg!(feature = "files") => 5,
        PosixErrno::EPERM => 1,
        PosixErrno::EBADF => 9,
        PosixErrno::EAGAIN => return ErrorNumber::NOT_READY,
        PosixErrno::ENOMEM => 12,
        PosixErrno::EBUSY => 16,
        PosixErrno::EEXIST => 17,
        PosixErrno::EXDEV => 18,
        PosixErrno::ENODEV => 19,
        PosixErrno::ENOTDIR => 20,
        PosixErrno::EISDIR => 21,
        PosixErrno::EINVAL => 22,
        PosixErrno::ENFILE => 23,
        PosixErrno::EMFILE => 24,
        PosixErrno::EFBIG => 27,
        PosixErrno::ENOSPC => 28,
        PosixErrno::ESPIPE => 29,
        PosixErrno::EROFS => 30,
        PosixErrno::EPIPE => 32,
        PosixErrno::ENAMETOOLONG => 36,
        PosixErrno::ENOTEMPTY => 39,
        PosixErrno::ELOOP => 40,
        PosixErrno::ENOTSUP => 95,
        PosixErrno::ETIMEDOUT => 110,
        PosixErrno::ESTALE => 116,
        _ => 5,
    })
}

/// `import` only reads.
#[cfg(not(feature = "files"))]
fn flags(_: OpenMode) -> Flags {
    AccessFlags::Read.into()
}

#[cfg(feature = "files")]
fn flags(mode: OpenMode) -> Flags {
    let (mut access, mut create) = (AccessFlags::empty(), CreateFlags::empty());
    access.set(AccessFlags::Read, mode.read());
    access.set(AccessFlags::Write, mode.write());
    create.set(CreateFlags::Create, mode.create());
    create.set(CreateFlags::Exclusive, mode.create_new());
    create.set(CreateFlags::Truncate, mode.truncate());
    let mut state = StateFlags::empty();
    state.set(StateFlags::Append, mode.append());
    Flags::new(access, Some(create), Some(state))
}

fn path_kind(kind: Kind) -> PathKind {
    match kind {
        Kind::Directory => PathKind::Directory,
        _ => PathKind::File,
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

    fn read_input(&mut self) -> Input {
        self.flush();
        let mut byte = [0];
        let read = self.stop.or(self.input.read(&mut byte));
        match suspend_on_cancellable(read) {
            // The interpreter calls `poll`, which stops the script.
            None => Input::NotReady,
            Some(Ok(1)) => Input::Byte(byte[0]),
            Some(_) => Input::End,
        }
    }

    fn files(&mut self) -> Option<&mut dyn Files> {
        Some(self)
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
        // `poll` comes after this function. It stops the script if the output is closed.
        if !self.closed {
            let sleep = task::sleep(Duration::from_micros(microseconds.into()));
            suspend_on_cancellable(self.stop.or(sleep));
        }
    }

    fn poll(&mut self) -> Control {
        suspend_on_cancellable(task::yield_now());
        if self.closed || self.stop.requested() {
            Control::Stop
        } else {
            Control::Continue
        }
    }
}

impl Files for ScriptHost {
    fn status(&mut self, path: &str) -> Result<Status, ErrorNumber> {
        let statistics = self.with_path(path, async |files, task, path| {
            files.get_statistics_for_task(task, &path).await
        })?;
        Ok(Status {
            kind: path_kind(statistics.kind),
            size: statistics.size,
            modified: Some(statistics.modification.as_u64()),
        })
    }

    fn open(&mut self, path: &str, mode: OpenMode) -> Result<FileNumber, ErrorNumber> {
        let place = self.free_place()?;
        let file = self.with_path(path, async |files, task, path| {
            #[cfg_attr(not(feature = "files"), expect(unused_mut))]
            let mut file = files.open(&path, flags(mode), task).await?;
            // For `tell`: each write goes to the end. A device has no position.
            #[cfg(feature = "files")]
            if mode.append() {
                let _ = file.set_position(&Position::End(0)).await;
            }
            Ok(file)
        })?;
        Ok(self.keep(place, Open::File(file)))
    }

    fn read(&mut self, file: FileNumber, buffer: &mut [u8]) -> Result<usize, ErrorNumber> {
        let stop = self.stop;
        let read = suspend_on_cancellable(stop.or(self.file(file)?.read(buffer)));
        read.ok_or(ErrorNumber::NOT_READY)?.map_err(number)
    }

    fn close(&mut self, file: FileNumber) -> Result<(), ErrorNumber> {
        let files = self.context.virtual_file_system;
        let place = self.open.get_mut(file.0 as usize).ok_or(BAD_FILE)?;
        // This frees the box before the suspension: a cancelled program does not run its frames.
        let open = *place.take().ok_or(BAD_FILE)?;
        match open {
            Open::File(file) => suspend_on_cancellable(file.close(files)),
            #[cfg(feature = "files")]
            Open::Directory(directory) => suspend_on_cancellable(directory.close(files)),
        }
        .map_err(number)
    }

    #[cfg(feature = "files")]
    fn write(&mut self, file: FileNumber, data: &[u8]) -> Result<usize, ErrorNumber> {
        let stop = self.stop;
        // The interpreter does not repeat a write after a stop, because the script ends.
        let written = suspend_on_cancellable(stop.or(self.file(file)?.write(data)));
        written.ok_or(ErrorNumber::NOT_READY)?.map_err(number)
    }

    #[cfg(feature = "files")]
    fn seek(&mut self, file: FileNumber, position: SeekFrom) -> Result<u64, ErrorNumber> {
        let position = match position {
            SeekFrom::Start(offset) => Position::Start(offset),
            SeekFrom::End(offset) => Position::End(offset),
            SeekFrom::Current(offset) => Position::Current(offset),
        };
        suspend_on_cancellable(self.file(file)?.set_position(&position)).map_err(number)
    }

    #[cfg(feature = "files")]
    fn flush(&mut self, file: FileNumber) -> Result<(), ErrorNumber> {
        let stop = self.stop;
        let flushed = suspend_on_cancellable(stop.or(self.file(file)?.flush()));
        flushed.ok_or(ErrorNumber::NOT_READY)?.map_err(number)
    }

    #[cfg(feature = "files")]
    fn open_directory(&mut self, path: &str) -> Result<FileNumber, ErrorNumber> {
        let place = self.free_place()?;
        let directory = self.with_path(path, async |files, task, path| {
            Directory::open(files, task, path).await
        })?;
        Ok(self.keep(place, Open::Directory(directory)))
    }

    #[cfg(feature = "files")]
    fn next_entry(
        &mut self,
        directory: FileNumber,
        name: &mut [u8],
    ) -> Result<Option<(usize, PathKind)>, ErrorNumber> {
        let Some(Some(open)) = self.open.get_mut(directory.0 as usize) else {
            return Err(BAD_FILE);
        };
        let Open::Directory(directory) = &mut **open else {
            return Err(BAD_FILE);
        };
        loop {
            let entry = suspend_on_cancellable(directory.read()).map_err(number)?;
            let Some(entry) = entry else {
                return Ok(None);
            };
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let length = entry.name.len();
            // `ENAMETOOLONG`.
            let place = name.get_mut(..length).ok_or(ErrorNumber(36))?;
            place.copy_from_slice(entry.name.as_bytes());
            return Ok(Some((length, path_kind(entry.kind))));
        }
    }

    #[cfg(feature = "files")]
    fn create_directory(&mut self, path: &str) -> Result<(), ErrorNumber> {
        self.with_path(path, async |files, task, path| {
            files.create_directory(task, &path).await
        })
    }

    #[cfg(feature = "files")]
    fn remove_file(&mut self, path: &str) -> Result<(), ErrorNumber> {
        self.remove(path, false)
    }

    #[cfg(feature = "files")]
    fn remove_directory(&mut self, path: &str) -> Result<(), ErrorNumber> {
        self.remove(path, true)
    }

    #[cfg(feature = "files")]
    fn rename(&mut self, from: &str, to: &str) -> Result<(), ErrorNumber> {
        let to = self.resolve(to).ok_or(ErrorNumber::NOT_FOUND)?;
        self.with_path(from, async move |files, task, from| {
            files.rename(task, &from, &to).await
        })
    }
}

#[cfg(all(test, feature = "files"))]
mod tests {
    use super::number;
    use io_error::Kind;

    #[test]
    fn an_error_has_the_number_of_linux() {
        for (kind, expected) in [
            (Kind::NotFound, 2),
            (Kind::MissingPathComponent, 2),
            (Kind::InputOutput, 5),
            (Kind::WouldBlock, 11),
            (Kind::PermissionDenied, 13),
            (Kind::ResourceBusy, 16),
            (Kind::AlreadyExists, 17),
            (Kind::DeviceUnavailable, 19),
            (Kind::NotADirectory, 20),
            (Kind::IsADirectory, 21),
            (Kind::InvalidArgument, 22),
            (Kind::NoSpace, 28),
            (Kind::InvalidSeek, 29),
            (Kind::ReadOnlyFileSystem, 30),
            (Kind::DirectoryNotEmpty, 39),
            (Kind::Unsupported, 95),
        ] {
            assert_eq!(number(kind).0, expected, "{kind:?}");
        }
    }
}
