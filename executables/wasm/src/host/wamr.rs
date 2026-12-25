mod admission;
#[cfg(feature = "wamr_diagnostics")]
mod diagnostics;
#[cfg(feature = "graphics")]
mod graphics;

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(feature = "task_metrics")]
use super::metrics_call::{
    TaskMetricsState,
    wamr_adapter::{self as task_metrics, call as task_metrics_call},
};

use core::num::NonZeroU32;

use portable_atomic_util::Arc;
use wamr_rust_sdk::interpreter::Error as InterpreterError;
use wamr_rust_sdk::interpreter::{
    Arguments, Call, Caller, HostFunction, HostModule, Instance as RuntimeInstance,
    Module as RuntimeModule, Runtime,
};
use xila::{
    executable::ExecutableContext,
    file_system::Path,
    task::{self, TaskIdentifier},
};

use super::{
    CallStatus, Engine, EngineSettings, ExecutionControl, GuestLaunch, LaunchOptions, Translation,
    error::{Error, Result},
    limits::Limit,
    operations::Stop,
    wasi::{
        DirectoryVariant, Pending, WasiContext,
        wamr_adapter::{self, IMPORTS},
    },
};

/// The imports of the engine. [`IMPORTS`] adds the WASI functions.
pub(crate) const HOST_MODULE: HostModule<State> = HostModule {
    name: c"host",
    functions: &[
        #[cfg(feature = "graphics")]
        HostFunction::new(
            c"xila_graphics_call_retry",
            c"(iiiiiiiiii)i",
            graphics::call,
        ),
        HostFunction::new(c"xila_task_metrics", c"(iiiii)i", task_metrics_call),
        HostFunction::new(c"hello", c"(i)", hello),
    ],
};

pub struct State {
    pub(crate) context: &'static ExecutableContext,
    task: TaskIdentifier,
    pub(crate) control: Arc<ExecutionControl>,
    pub(crate) wasi: WasiContext,
    /// The WASI call that waits, from its import until the resume.
    pub(crate) pending: Option<Pending>,
    #[cfg(feature = "task_metrics")]
    pub(crate) task_metrics: task_metrics::State,
    /// WAMR runs the start function of the module during the instantiation.
    /// That call cannot suspend, so a WASI call that must wait traps.
    pub(crate) in_start_function: bool,
    #[cfg(feature = "graphics")]
    graphics: graphics::State,
}

impl State {
    pub(crate) fn new(
        context: &'static ExecutableContext,
        task: TaskIdentifier,
        control: Arc<ExecutionControl>,
        wasi: WasiContext,
    ) -> Self {
        Self {
            context,
            task,
            control,
            wasi,
            pending: None,
            #[cfg(feature = "task_metrics")]
            task_metrics: Default::default(),
            in_start_function: true,
            #[cfg(feature = "graphics")]
            graphics: graphics::State::new(context.graphics_manager),
        }
    }

    pub(crate) fn stop(&self) -> Stop<'_> {
        Stop {
            control: &self.control,
            manager: self.context.task_manager,
            task: self.task,
        }
    }
}

/// The task metrics import of a build without the feature, as on Wasmi: a
/// guest that imports it starts, and reads nothing.
#[cfg(not(feature = "task_metrics"))]
fn task_metrics_call(_: Caller<'_, State>, _: Arguments<'_>) -> i32 {
    xila_task_metrics::STATUS_UNAVAILABLE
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

    let end = &raw const _stack_end;
    let start = &raw const _stack_start;
    end.with_addr(native_stack_boundary_address(start.addr(), end.addr()))
}

#[cfg(any(
    all(test, target_os = "linux"),
    all(target_os = "none", target_arch = "xtensa")
))]
fn native_stack_boundary_address(start: usize, end: usize) -> usize {
    const MARGIN: usize = 12 * 1024;
    // A start below the end is not a valid stack: use the end, with no margin.
    end + MARGIN.min(start.saturating_sub(end) / 2)
}

/// Settings for the WAMR classic interpreter.
#[derive(Clone, Copy)]
pub struct WamrEngine {
    #[cfg(feature = "code_store")]
    pub code_store: Option<super::CodeStoreLookup>,
    pub stack_size: usize,
    pub instruction_limit: NonZeroU32,
}

impl WamrEngine {
    pub const DEFAULT: Self = Self {
        #[cfg(feature = "code_store")]
        code_store: None,
        stack_size: 12 * 1024,
        instruction_limit: NonZeroU32::new(100_000).unwrap(),
    };
}

#[cfg(not(feature = "code_store"))]
pub struct Source {
    bytes: alloc::vec::Vec<u8>,
    maximum_pages: u32,
    memory_block: usize,
}

pub struct Module<'runtime> {
    module: RuntimeModule<'runtime, State>,
    maximum_pages: u32,
    memory_block: usize,
}

/// Says why WAMR cannot load a module.
fn load_error(error: InterpreterError) -> Error {
    match error {
        InterpreterError::UnlinkedImport => Error::UnsupportedModule(
            "it imports a function that this board does not provide, or with another type",
        ),
        error => error.into(),
    }
}

/// Says why WAMR cannot instantiate a module with a linear memory block of
/// `memory_block` bytes.
fn instantiation_error(error: InterpreterError, memory_block: usize) -> Error {
    match error {
        InterpreterError::Instantiation(message)
            if message.ends_with("allocate linear memory failed") =>
        {
            Limit::OutOfMemory {
                bytes: memory_block,
            }
            .into()
        }
        error => error.into(),
    }
}

pub struct Instance<'module, 'runtime> {
    instance: RuntimeInstance<'module, 'runtime, State>,
    instruction_limit: NonZeroU32,
}

#[cfg(feature = "code_store")]
pub struct LaunchRuntime {
    interpreter: Runtime<State>,
    bytes: super::integrity::ModuleBytes,
    maximum_pages: u32,
    memory_block: usize,
}

#[cfg(feature = "code_store")]
fn prepare_bytes(
    mut bytes: super::integrity::ModuleBytes,
    options: LaunchOptions,
) -> Result<(LaunchRuntime, ())> {
    let (maximum_pages, memory_block) = admission::memory_block(bytes.as_ref(), options)?;
    let interpreter = Runtime::new(IMPORTS)?;
    if let super::integrity::ModuleBytes::File(source) = &mut bytes {
        interpreter.prepare_binary(source).map_err(load_error)?;
    }
    Ok((
        LaunchRuntime {
            interpreter,
            bytes,
            maximum_pages,
            memory_block,
        },
        (),
    ))
}

impl Engine for WamrEngine {
    #[cfg(not(feature = "code_store"))]
    type Runtime = Runtime<State>;
    #[cfg(feature = "code_store")]
    type Runtime = LaunchRuntime;
    #[cfg(not(feature = "code_store"))]
    type Source = Source;
    #[cfg(feature = "code_store")]
    type Source = ();
    type Module<'runtime> = Module<'runtime>;
    type Instance<'module, 'runtime: 'module> = Instance<'module, 'runtime>;
    type Continuation = ();

    const SOURCE_HEADROOM: usize = 0;
    const DEBUG_ERRORS: bool = false;

    fn settings(&self) -> EngineSettings {
        EngineSettings {
            stack_size: self.stack_size,
            instruction_limit: self.instruction_limit,
            translation: Translation::DEFAULT,
        }
    }

    #[cfg(feature = "code_store")]
    fn code_store(&self) -> Option<super::CodeStoreLookup> {
        self.code_store
    }

    #[cfg(feature = "code_store")]
    fn prepare_stored(
        &self,
        module: super::StoredModule,
        options: LaunchOptions,
        _: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)> {
        prepare_bytes(super::integrity::ModuleBytes::Stored(module), options)
    }

    #[cfg(feature = "code_store")]
    fn prepare(
        &self,
        bytes: alloc::vec::Vec<u8>,
        options: LaunchOptions,
        _: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)> {
        prepare_bytes(super::integrity::ModuleBytes::File(bytes), options)
    }

    #[cfg(not(feature = "code_store"))]
    fn prepare(
        &self,
        bytes: alloc::vec::Vec<u8>,
        options: LaunchOptions,
        _: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)> {
        let (maximum_pages, memory_block) = admission::memory_block(&bytes, options)?;
        let runtime = Runtime::new(IMPORTS)?;
        Ok((
            runtime,
            Source {
                bytes,
                maximum_pages,
                memory_block,
            },
        ))
    }

    async fn load<'runtime>(
        &self,
        runtime: &'runtime Self::Runtime,
        source: Self::Source,
        _: LaunchOptions,
    ) -> Result<Module<'runtime>> {
        #[cfg(feature = "code_store")]
        let (module, source) = {
            let () = source;
            let module = runtime
                .interpreter
                .load_read_only(runtime.bytes.as_ref())
                .map_err(load_error)?;
            (module, runtime)
        };
        #[cfg(not(feature = "code_store"))]
        let module = runtime.load(source.bytes).map_err(load_error)?;
        Ok(Module {
            module,
            maximum_pages: source.maximum_pages,
            memory_block: source.memory_block,
        })
    }

    async fn instantiate<'module, 'runtime: 'module>(
        &self,
        module: &'module mut Self::Module<'runtime>,
        launch: GuestLaunch<'_>,
    ) -> Result<Instance<'module, 'runtime>> {
        let GuestLaunch {
            standard,
            task,
            control,
            settings,
            path,
            arguments,
            #[cfg(feature = "task_metrics")]
            options,
            ..
        } = launch;
        let stack_size = u32::try_from(settings.stack_size)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or(Error::UnsupportedModule("invalid interpreter stack size"))?;
        let context = standard.context;
        let root_directory =
            DirectoryVariant::preopen(context.virtual_file_system, task, Path::from_str("/")).await;
        let wasi = WasiContext::new(context, task, standard, path, arguments, root_directory)?;
        #[allow(unused_mut, reason = "The task metrics policy needs a mutable state")]
        let mut state = State::new(context, task, control, wasi);
        #[cfg(feature = "task_metrics")]
        {
            state.task_metrics.native = TaskMetricsState::new(options);
        }
        state.stop().check()?;
        #[allow(unused_mut, reason = "The native stack boundary is set on Xtensa")]
        let mut instance = module
            .module
            .instantiate(state, stack_size, module.maximum_pages)
            .map_err(|error| instantiation_error(error, module.memory_block))?;
        instance.data_mut().in_start_function = false;
        // Linux keeps the default of the SDK. See #424.
        #[cfg(all(target_os = "none", target_arch = "xtensa"))]
        // SAFETY: Every call and resume of this guest runs on the executor stack
        // that `native_stack_boundary` describes. Moving the executor to core 1
        // requires its stack bounds instead (xila-project/platforms#246).
        unsafe {
            instance.set_native_stack_boundary(native_stack_boundary());
        }

        Ok(Instance {
            instance,
            instruction_limit: settings.instruction_limit,
        })
    }

    async fn call<'module, 'runtime: 'module>(
        &self,
        guest: &mut Self::Instance<'module, 'runtime>,
    ) -> Result<CallStatus<()>> {
        let call = guest.instance.call(c"_start", guest.instruction_limit);
        classify_call(guest.instance.data(), call)
    }

    async fn resume<'module, 'runtime: 'module>(
        &self,
        guest: &mut Self::Instance<'module, 'runtime>,
        (): (),
    ) -> Result<CallStatus<()>> {
        let instance = &mut guest.instance;
        if let Some(pending) = instance.data_mut().pending.take() {
            let call = wamr_adapter::resume(instance, pending, guest.instruction_limit).await?;
            return classify_call(instance.data(), call);
        }
        #[cfg(feature = "task_metrics")]
        if let Some(request) = instance.data_mut().task_metrics.pending.take() {
            let call = task_metrics::resume(instance, request, guest.instruction_limit).await?;
            return classify_call(instance.data(), call);
        }
        #[cfg(feature = "graphics")]
        if let Some(pending) = instance.data_mut().graphics.pending.take() {
            graphics::complete_pending(instance, pending).await?;
        } else {
            task::yield_now().await;
        }
        #[cfg(not(feature = "graphics"))]
        task::yield_now().await;

        instance.data().stop().check()?;
        let call = instance.resume(guest.instruction_limit);
        classify_call(instance.data(), call)
    }
}

pub(crate) fn classify_call(
    state: &State,
    call: core::result::Result<Call, wamr_rust_sdk::interpreter::Error>,
) -> Result<CallStatus<()>> {
    state.stop().check()?;
    if let Some(code) = state.wasi.exit_code {
        return Err(Error::Runtime(code));
    }
    let call = match call {
        Ok(call) => call,
        Err(error) => {
            #[cfg(feature = "wamr_diagnostics")]
            diagnostics::report_trap(&error);
            return Err(Error::from(error));
        }
    };
    Ok(match call {
        // A WASI import asked for a suspension, but no instruction was left
        // to stop at, such as after a tail call from the entry function. The
        // operation and the guest result are lost.
        Call::Complete if state.pending.is_some() => {
            return Err(Error::UnsupportedModule(
                "the guest call ended while a WASI call waited",
            ));
        }
        Call::Complete => CallStatus::Complete(()),
        Call::Suspended => CallStatus::Suspended(()),
    })
}
