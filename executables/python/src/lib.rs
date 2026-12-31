//! `python SCRIPT [ARGUMENTS]` runs a Python script with MicroPython.
#![no_std]

extern crate alloc;

// https://github.com/AlixANNERAUD/micropython_rust/issues/8
#[cfg(all(
    feature = "float",
    target_os = "none",
    any(
        target_arch = "arm",
        all(
            any(target_arch = "riscv32", target_arch = "riscv64"),
            target_feature = "f"
        )
    )
))]
compile_error!("With Clang, floating-point values can be wrong after a Python exception");

mod host;

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{
    fmt::{self, Write as _},
    mem::MaybeUninit,
    num::NonZeroUsize,
    sync::atomic::Ordering::Relaxed,
};
use embedded_io_async::Write as _;
use executable::{
    ExecutableContext, ExecutableTrait, ExecutableWrapper, MainFuture, Standard,
    mount_executable_with_access,
};
use file_system::{Path, PathOwned, Permissions};
use host::{ScriptHost, Stop};
use micropython::{Error, Interpreter, Limits, Python, SetupError};
use portable_atomic::AtomicUsize;
use stackful::{Coroutine, Stack, suspend_on_cancellable};
use task::TaskIdentifier;
use users::names::SUDO_GROUP_IDENTIFIER;
use virtual_file_system::File;

/// The size of the heap of a script. The firmware has one interpreter, so also one size: `mount`
/// sets it.
static HEAP_SIZE: AtomicUsize = AtomicUsize::new(0);
/// The part of the stack for the file system, the terminal and the interrupts. The interpreter has
/// its own part.
const HOST_STACK: usize = if usize::BITS == 32 { 4 } else { 64 } * 1024;

/// Root and the group `sudo` can start the program.
const ACCESS: Permissions = Permissions::from_octal(0o750).unwrap();

const FAILURE_STATUS: i32 = 1;
const USAGE_STATUS: i32 = 2;
/// `EBUSY`.
const BUSY_STATUS: i32 = 16;
/// The status of a command that Control+C stopped, as in the shell.
const STOPPED_STATUS: i32 = 130;

pub struct PythonExecutable;

impl ExecutableTrait for PythonExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(run(standard, arguments, None))
    }
}

/// Mount the program for root and the group `sudo` only. `task` must be a task of root.
///
/// The interpreter is C code in the firmware, so a script can have the rights of the firmware if
/// it finds a fault there.
///
/// `heap_size` is the number of bytes for the objects of a script. The program reserves them only
/// while a script runs. The README has the sizes for the boards.
pub async fn mount(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    path: impl AsRef<Path>,
    heap_size: usize,
) -> io_error::Result<()> {
    HEAP_SIZE.store(heap_size, Relaxed);
    mount_executable_with_access(
        context.virtual_file_system,
        task,
        path.as_ref(),
        ExecutableWrapper::new(PythonExecutable, context).leak(),
        Some(SUDO_GROUP_IDENTIFIER),
        ACCESS,
    )
    .await
}

/// Run the script `arguments[0]`. `directory` is the base of its relative import paths. The default
/// is the current directory. Mount `python` first: the size of the heap comes from there.
pub async fn run(
    standard: Standard<'static>,
    arguments: Vec<String>,
    directory: Option<PathOwned>,
) -> Result<(), NonZeroUsize> {
    let context = standard.context;
    let stop = Stop {
        manager: context.task_manager,
        task: context.task_manager.get_current_task_identifier().await,
    };
    let (input, output, mut error) = standard.split();
    let host = ScriptHost::new(context, stop, input, output, directory);
    let status = match interpret(host, &mut error, stop, &arguments).await {
        Ok(status) => status,
        Err(Refusal(message, status)) => {
            let _ = stop.or(error.write_all(message.as_bytes())).await;
            status
        }
    };
    NonZeroUsize::new(status.unsigned_abs() as usize).map_or(Ok(()), Err)
}

/// The script does not start: a message and a status.
struct Refusal(&'static str, i32);

const NO_MEMORY: Refusal = Refusal("python: not enough memory\n", FAILURE_STATUS);

impl From<SetupError> for Refusal {
    fn from(error: SetupError) -> Self {
        match error {
            SetupError::AlreadyActive => Self("python: another script is running\n", BUSY_STATUS),
            _ => NO_MEMORY,
        }
    }
}

async fn interpret(
    host: ScriptHost,
    error: &mut File<'static>,
    stop: Stop,
    arguments: &[String],
) -> Result<i32, Refusal> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let [script, arguments @ ..] = &arguments[..] else {
        return Err(Refusal("Usage: python SCRIPT [ARGUMENTS]\n", USAGE_STATUS));
    };
    let limits = Limits {
        // A stop request ends a sleep, so the script does not wake to look for one.
        sleep_interval: u32::MAX,
        ..Limits::default()
    };
    // An empty heap is too small. This only finds another script before the large reservations.
    if let Err(error @ SetupError::AlreadyActive) = Interpreter::new(&mut [], limits) {
        return Err(error.into());
    }
    let stack = Stack::try_with_min_size(limits.stack + HOST_STACK, stackful::MIN_STACK_SIZE)
        .ok_or(NO_MEMORY)?;
    let mut heap = Vec::new();
    let heap_size = HEAP_SIZE.load(Relaxed);
    heap.try_reserve_exact(heap_size).map_err(|_| NO_MEMORY)?;
    heap.resize(heap_size, MaybeUninit::uninit());
    let mut state = State {
        script,
        arguments,
        interpreter: Interpreter::new(&mut heap, limits)?,
        host,
        error: ErrorOutput(error, stop),
        stop,
    };
    let state = (&raw mut state).cast::<State<'static>>();
    // SAFETY: The coroutine ends or is dropped before `state` and all that it borrows, which this
    // future does not use in the meantime. The interpreter checks its part of the stack, and the
    // rest is for the host. No frame owns a resource during a suspension: `state` and the futures
    // of `suspend_on_cancellable` own them. A panic of the firmware does not unwind.
    let coroutine = unsafe { Coroutine::new(stack, move || (*state).run()) };
    Ok(stackful::drive(coroutine).await)
}

/// All that a script uses. It is outside the coroutine, because a cancelled program loses the
/// frames of its coroutine and runs no destructor in them. The drop of the interpreter lets the
/// next script start.
struct State<'a> {
    script: &'a str,
    arguments: &'a [&'a str],
    interpreter: Interpreter<'a>,
    host: ScriptHost,
    error: ErrorOutput<'a>,
    stop: Stop,
}

impl State<'_> {
    fn run(&mut self) -> i32 {
        let status = self.interpreter.run(&mut self.host, |python| {
            match python.run_file(self.script, self.arguments) {
                Ok(()) => 0,
                // The output is closed, or the program must stop.
                Err(Error::Abort) => FAILURE_STATUS,
                Err(error) => report(python, &error, &mut self.error),
            }
        });
        self.host.flush();
        if self.stop.requested() {
            STOPPED_STATUS
        } else if self.host.closed {
            FAILURE_STATUS
        } else {
            status
        }
    }
}

/// Write the text of an error, and give the status of the program.
fn report(mut python: Python<'_>, error: &Error<'_>, output: &mut ErrorOutput<'_>) -> i32 {
    // The output of the script comes first.
    let _ = python.write_str("");
    if let (Error::Exit(exit), Some(status)) = (error, error.exit_code()) {
        // `sys.exit("text")`.
        if let Ok(value) = exit.attribute("value")
            && let Some(text) = value.as_str()
        {
            let _ = writeln!(output, "{text}");
        }
        return status;
    }
    let _ = error.write_traceback(output);
    FAILURE_STATUS
}

/// The standard error, for a formatter in the coroutine.
struct ErrorOutput<'a>(&'a mut File<'static>, Stop);

impl fmt::Write for ErrorOutput<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let written = self.1.or(self.0.write_all(text.as_bytes()));
        match suspend_on_cancellable(written) {
            Some(Ok(())) => Ok(()),
            _ => Err(fmt::Error),
        }
    }
}
