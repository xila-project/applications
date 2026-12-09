use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::num::NonZeroU32;

use wasmi::{Caller, Linker, Store, StoreLimitsBuilder, TypedResumableCall};
use xila::{file_system::Path, log};

use super::{
    CallStatus, Engine, EngineSettings, GuestLaunch, LaunchOptions, Result, Translation, execution,
    linear_memory,
    store::GlobalStore,
    wasi::{self, DirectoryVariant, FileSystemItem, FileVariant, Prestat, WasiContext},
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
    initializer: Option<String>,
}

pub struct Instance {
    instance: wasmi::Instance,
    store: Store<GlobalStore>,
    // Drop the instance and store before the linked backing.
    _memory_buffer: Option<linear_memory::MemoryBuffer>,
    initializer: Option<String>,
    initializing: bool,
    instruction_limit: NonZeroU32,
}

impl Instance {
    fn start(&mut self, name: &str) -> Result<TypedResumableCall<()>> {
        let function = self.instance.get_typed_func::<(), ()>(&self.store, name)?;
        execution::start_call(&mut self.store, function, (), self.instruction_limit)
    }

    fn advance(
        &mut self,
        call: TypedResumableCall<()>,
    ) -> Result<CallStatus<TypedResumableCall<()>>> {
        let status = execution::classify_call(&self.store, call)?;
        if self.initializing && matches!(status, CallStatus::Complete(())) {
            self.initializing = false;
            let call = self.start("_start")?;
            return execution::classify_call(&self.store, call);
        }
        Ok(status)
    }
}

impl Engine for WasmiEngine {
    type Runtime = wasmi::Engine;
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

    fn runtime(&self, settings: EngineSettings) -> Result<Self::Runtime> {
        Ok(wasmi::Engine::new(&super::engine::configuration(
            settings.translation,
        )))
    }

    async fn load(
        &self,
        engine: &Self::Runtime,
        source: Vec<u8>,
        options: LaunchOptions,
    ) -> Result<Module> {
        let (module, memory_plan, initializer) = linear_memory::compile(
            engine,
            source,
            options.memory_growth_allowance,
            options.memory_limit,
        )?;
        Ok(Module {
            engine: engine.clone(),
            module: Some(module),
            memory_plan,
            initializer,
        })
    }

    async fn instantiate<'module, 'runtime: 'module>(
        &self,
        module: &'module mut Self::Module<'runtime>,
        launch: GuestLaunch<'_>,
    ) -> Result<Instance> {
        let GuestLaunch {
            standard,
            task,
            control,
            options,
            settings,
            path,
            arguments: guest_arguments,
        } = launch;
        let context = standard.context;
        let engine = &module.engine;
        let (_standard_in, standard_out, standard_error) = standard.split();
        let root_directory =
            DirectoryVariant::preopen(context.virtual_file_system, task, Path::from_str("/")).await;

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
                wasi: WasiContext {
                    files: alloc::collections::BTreeMap::new(),
                    next_fd: 3,
                    arguments: {
                        let mut arguments = alloc::vec![path.to_string()];
                        arguments.extend(guest_arguments);
                        arguments
                    },
                    environment: context
                        .task_manager
                        .get_environment_variables(task)?
                        .into_iter()
                        .map(|variable| {
                            (
                                variable.get_name().to_string(),
                                variable.get_value().to_string(),
                            )
                        })
                        .collect(),
                    task,
                    prestats: Default::default(),
                    exit_code: None,
                },
            },
        );

        store.limiter(|data| &mut data.resource_limits);

        {
            let data = store.data_mut();
            data.wasi.files.insert(
                0,
                FileSystemItem::StandardInput(FileVariant {
                    file: _standard_in.into_synchronous_file(),
                })
                .into(),
            );
            data.wasi.files.insert(
                1,
                FileSystemItem::StandardOutput(FileVariant {
                    file: standard_out.into_synchronous_file(),
                })
                .into(),
            );
            data.wasi.files.insert(
                2,
                FileSystemItem::StandardError(FileVariant {
                    file: standard_error.into_synchronous_file(),
                })
                .into(),
            );
            match root_directory {
                Err(error) => {
                    // Without a confined root the guest gets no file system at all.
                    log::warning!("WebAssembly guest runs without a preopened directory: {error}");
                }
                Ok(root_directory) => {
                    data.wasi
                        .files
                        .insert(3, FileSystemItem::Directory(root_directory).into());
                    data.wasi.next_fd = 4;
                    data.wasi.prestats.insert(
                        3,
                        Prestat {
                            name: b"/".to_vec(),
                        },
                    );
                }
            }
        }

        let mut linker = Linker::<GlobalStore>::new(engine);

        wasi::register::add_wasi_to_linker(&mut linker)?;
        super::add_task_metrics_to_linker(&mut linker)?;
        #[cfg(feature = "graphics")]
        super::graphics::wasmi::add_to_linker(&mut linker)?;

        linker.func_wrap(
            "host",
            "hello",
            |caller: Caller<'_, GlobalStore>, param: i32| {
                log::information!(
                    "Hello from WebAssembly! Got {} from WebAssembly and my host state is: {}",
                    param,
                    caller.data()
                );
            },
        )?;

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
            initializer: module.initializer.take(),
            initializing: false,
            instruction_limit: settings.instruction_limit,
        })
    }

    async fn call<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
    ) -> Result<CallStatus<Self::Continuation>> {
        let initializer = instance.initializer.take();
        instance.initializing = initializer.is_some();
        let call = instance.start(initializer.as_deref().unwrap_or("_start"))?;
        instance.advance(call)
    }

    async fn resume<'module, 'runtime: 'module>(
        &self,
        instance: &mut Self::Instance<'module, 'runtime>,
        call: Self::Continuation,
    ) -> Result<CallStatus<Self::Continuation>> {
        let call =
            execution::resume_call(&mut instance.store, call, instance.instruction_limit).await?;
        instance.advance(call)
    }
}
