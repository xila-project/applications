mod admission;
#[cfg(feature = "graphics")]
mod graphics;
mod wasi;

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
