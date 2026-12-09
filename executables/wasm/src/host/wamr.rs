mod admission;
#[cfg(feature = "graphics")]
mod graphics;
mod wasi;

#[cfg(all(test, target_os = "linux"))]
mod tests;

use core::num::NonZeroU32;

use portable_atomic_util::Arc;
use wamr_rust_sdk::interpreter::{
    Arguments, Call, Caller, HostFunction, HostModule, Module, Parameter, Runtime,
};
use xila::{
    executable::{ExecutableContext, Standard},
    task::{self, TaskIdentifier, signal::Signal},
    virtual_file_system::SynchronousFile,
};

use super::{
    ExecutionControl, LaunchOptions,
    error::{Error, Result},
};

static IMPORTS: &[HostModule<State>] = &[
    HostModule {
        name: c"host",
        functions: &[
            #[cfg(feature = "graphics")]
            HostFunction::new(
                c"xila_graphics_call_retry",
                &[Parameter::I32; 10],
                true,
                graphics::call,
            ),
            HostFunction::new(c"hello", &[Parameter::I32], false, hello),
        ],
    },
    HostModule {
        name: c"wasi_snapshot_preview1",
        functions: wasi::FUNCTIONS,
    },
];

pub(super) struct State {
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    control: Arc<ExecutionControl>,
    output: SynchronousFile<'static>,
    error: SynchronousFile<'static>,
    exit: Option<i32>,
    #[cfg(feature = "graphics")]
    graphics: graphics::State,
}

impl State {
    fn check_stop(&self) -> Result<()> {
        if self.control.is_stopped()
            || super::shutdown_requested()
            || matches!(
                self.context.task_manager.peek_signal(self.task),
                Ok(Some(Signal::Termination | Signal::Interrupt))
            )
        {
            return Err(Error::Interrupted);
        }
        Ok(())
    }
}

fn hello(_caller: Caller<'_, State>, arguments: Arguments<'_>) -> i32 {
    xila::log::information!("Hello from WebAssembly! Got {}", arguments.i32(0).unwrap());
    0
}

/// Returns the boundary of the native stack that runs guests on an ESP32 or
/// ESP32-S3 board.
///
/// The thread-mode executor polls every task on the CPU 0 main stack. It
/// grows down from `_stack_start` to `_stack_end`. The SDK default is
/// `_stack_end` plus 1 KiB, and esp-hal puts its stack guard word at
/// `_stack_end` plus 60 bytes. That leaves less than the 5.3 KiB that the
/// deepest graphics import needs after the check (frame sizes in the 9
/// December 2026 firmware for the classic WT32-SC01; 4.2 KiB measured on
/// Linux). Interrupt frames add about 2.2 KiB: three nested levels of 256
/// bytes of context plus the handlers. The margin is 12 KiB. It covers these
/// sums, the interpreter frames and calls through function pointers.
///
/// The margin uses no RAM. It moves the point where a guest traps. The board
/// linker scripts require a main stack of at least 40 KiB, and the executor
/// polls a guest a few frames below the top of the stack, so the margin does
/// not trap a normal guest. No board measurement of the stack after a guest
/// call exists yet (#424).
/// Half of the stack is the upper limit of the margin for a smaller stack.
///
/// This function assumes that the guest runs on core 0. A guest on the other
/// core needs the boundary of the stack of that core.
#[cfg(all(target_os = "none", target_arch = "xtensa"))]
fn native_stack_boundary() -> *const u8 {
    unsafe extern "C" {
        static _stack_start: u8;
        static _stack_end: u8;
    }

    const MARGIN: usize = 12 * 1024;
    let end = &raw const _stack_end;
    let size = (&raw const _stack_start).addr() - end.addr();
    end.wrapping_add(MARGIN.min(size / 2))
}

pub(super) fn prepare(source: &[u8], options: LaunchOptions) -> Result<(Runtime<State>, u32)> {
    let maximum_pages = admission::maximum_pages(source, options)?;
    Ok((Runtime::new(IMPORTS)?, maximum_pages))
}

pub(super) async fn run(
    module: Module<'_, State>,
    standard: Standard<'static>,
    task: TaskIdentifier,
    control: Arc<ExecutionControl>,
    budget: NonZeroU32,
    stack_size: usize,
    maximum_pages: u32,
) -> Result<()> {
    let stack_size = u32::try_from(stack_size)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or(Error::UnsupportedModule("invalid interpreter stack size"))?;
    let context = standard.context;
    let (_input, output, error) = standard.split();
    let state = State {
        context,
        task,
        control,
        output: output.into_synchronous_file(),
        error: error.into_synchronous_file(),
        exit: None,
        #[cfg(feature = "graphics")]
        graphics: graphics::State::new(context.graphics_manager),
    };
    state.check_stop()?;
    let mut instance = module.instantiate(state, stack_size, maximum_pages)?;

    // Linux keeps the default of the SDK. See #424.
    #[cfg(all(target_os = "none", target_arch = "xtensa"))]
    // SAFETY: Every call and resume of this guest runs on the executor stack
    // that `native_stack_boundary` describes.
    unsafe {
        instance.set_native_stack_boundary(native_stack_boundary());
    }

    let mut call = instance.call(c"_start", budget);
    loop {
        instance.data().check_stop()?;
        if let Some(code) = instance.data().exit {
            return Err(Error::Runtime(code));
        }
        match call? {
            Call::Complete => return Ok(()),
            Call::Suspended => {
                #[cfg(feature = "graphics")]
                if let Some(pending) = instance.data_mut().graphics.pending.take() {
                    graphics::complete_pending(&mut instance, pending).await?;
                } else {
                    task::yield_now().await;
                }
                #[cfg(not(feature = "graphics"))]
                task::yield_now().await;
                instance.data().check_stop()?;
                call = instance.resume(budget);
            }
        }
    }
}
