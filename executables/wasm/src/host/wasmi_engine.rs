use alloc::vec::Vec;
use core::num::NonZeroU32;

use wasmi::{Linker, Store, StoreLimitsBuilder, TypedResumableCall};
use xila::file_system::Path;

use super::{
    CallStatus, Engine, EngineSettings, GuestLaunch, LaunchOptions, Result, Translation, admission,
    execution, linear_memory,
    store::GlobalStore,
    wasi::{self, DirectoryVariant, WasiContext},
};

/// Settings for the Wasmi interpreter.
#[derive(Clone, Copy)]
pub struct WasmiEngine {
    pub instruction_limit: NonZeroU32,
    pub translation: Translation,
}

impl WasmiEngine {
    pub const DEFAULT: Self = Self {
        instruction_limit: NonZeroU32::new(100_000).unwrap(),
        translation: Translation::DEFAULT,
    };
}

pub struct Module {
    engine: wasmi::Engine,
    module: Option<wasmi::Module>,
    memory_plan: Option<linear_memory::MemoryPlan>,
}

pub struct Instance {
    instance: wasmi::Instance,
    store: Store<GlobalStore>,
    // Drop the instance and store before the linked backing.
    _memory_buffer: Option<linear_memory::MemoryBuffer>,
    instruction_limit: NonZeroU32,
}

impl Instance {
    #[inline(never)]
    fn start(&mut self) -> Result<TypedResumableCall<()>> {
        let function = self
            .instance
            .get_typed_func::<(), ()>(&self.store, "_start")?;
        execution::start_call(&mut self.store, function, (), self.instruction_limit)
    }
}

impl Engine for WasmiEngine {
    type Runtime = wasmi::Engine;
    type Source = Vec<u8>;
    type Module<'runtime> = Module;
    type Instance<'module, 'runtime: 'module> = Instance;
    type Continuation = TypedResumableCall<()>;

    const SOURCE_HEADROOM: usize = linear_memory::SOURCE_HEADROOM;
    const DEBUG_ERRORS: bool = true;

    fn settings(&self) -> EngineSettings {
        EngineSettings {
            stack_size: 4096,
            instruction_limit: self.instruction_limit,
            translation: self.translation,
        }
    }

    fn prepare(
        &self,
        source: Vec<u8>,
        _: LaunchOptions,
        settings: EngineSettings,
    ) -> Result<(Self::Runtime, Self::Source)> {
        let engine = wasmi::Engine::new(&super::engine::configuration(settings.translation));
        Ok((engine, source))
    }

    async fn load(
        &self,
        engine: &Self::Runtime,
        source: Vec<u8>,
        options: LaunchOptions,
    ) -> Result<Module> {
        admission::check(&source, options, cfg!(feature = "memory_64"))?;
        let (module, memory_plan) = linear_memory::compile(
            engine,
            source,
            options.memory_growth_allowance,
            options.memory_limit,
        )?;
        Ok(Module {
            engine: engine.clone(),
            module: Some(module),
            memory_plan,
        })
    }

    async fn instantiate<'module, 'runtime: 'module>(
        &self,
        module: &'module mut Self::Module<'runtime>,
        launch: GuestLaunch<'_>,
    ) -> Result<Instance> {
        let root_directory = DirectoryVariant::preopen(
            launch.standard.context.virtual_file_system,
            launch.task,
            Path::from_str("/"),
        )
        .await;
        build_instance(module, launch, root_directory)
    }

    async fn call<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
    ) -> Result<CallStatus<Self::Continuation>> {
        let call = instance.start()?;
        execution::classify_call(&instance.store, call)
    }

    async fn resume<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
        call: Self::Continuation,
    ) -> Result<CallStatus<Self::Continuation>> {
        let call =
            execution::resume_call(&mut instance.store, call, instance.instruction_limit).await?;
        execution::classify_call(&instance.store, call)
    }
}

#[inline(never)]
fn build_instance(
    module: &mut Module,
    launch: GuestLaunch<'_>,
    root_directory: xila::io_error::Result<DirectoryVariant>,
) -> Result<Instance> {
    let GuestLaunch {
        standard,
        task,
        control,
        options,
        settings,
        path,
        arguments,
    } = launch;
    let context = standard.context;
    let engine = &module.engine;
    let wasi = WasiContext::new(context, task, standard, path, arguments, root_directory)?;

    let mut memory_buffer = module
        .memory_plan
        .take()
        .map(linear_memory::MemoryBuffer::allocate)
        .transpose()?;
    let mut store = Store::new(
        engine,
        GlobalStore {
            resource_limits: StoreLimitsBuilder::new()
                .table_elements(options.table_element_limit)
                .build(),
            control,
            context,
            pending: None,
            #[cfg(feature = "task_metrics")]
            task_metrics: super::TaskMetricsState::new(options),
            #[cfg(feature = "graphics")]
            graphics: super::graphics::GraphicsState::new(context.graphics_manager),
            wasi,
        },
    );

    store.limiter(|data| &mut data.resource_limits);

    let mut linker = Linker::<GlobalStore>::new(engine);

    wasi::register::add_wasi_to_linker(&mut linker)?;
    super::add_task_metrics_to_linker(&mut linker)?;
    #[cfg(feature = "graphics")]
    super::graphics::wasmi::add_to_linker(&mut linker)?;

    if let Some(memory_buffer) = memory_buffer.as_mut() {
        // SAFETY: This links the buffer once. The store and linker are
        // declared after the buffer and drop before it on every path.
        unsafe { memory_buffer.link(&mut store, &mut linker) }?;
    }
    let instance = linker.instantiate_and_start(&mut store, &module.module.take().unwrap())?;
    drop(linker);
    Ok(Instance {
        instance,
        store,
        _memory_buffer: memory_buffer,
        instruction_limit: settings.instruction_limit,
    })
}
