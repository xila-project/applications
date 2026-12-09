use alloc::{boxed::Box, string::String, vec::Vec};

use portable_atomic_util::Arc;
use xila::{
    executable::{ExecutableContext, GET_MAIN_FUNCTION, MainFunction, Standard},
    file_system::{
        ControlCommand, ControlCommandIdentifier, DirectBaseOperations, DirectCharacterDevice,
        MountOperations, Path, Permissions, ready,
    },
    shared::AnyByLayout,
    task::TaskIdentifier,
};

use super::{Engine, ExecutionControl, LaunchOptions, main::execute};

/// Default extra bytes for guests without a declared memory maximum.
pub const DEFAULT_MEMORY_GROWTH_ALLOWANCE: usize = 64 * 1024;

/// A runner with the engine and limits selected by its launcher.
#[derive(Clone, Copy)]
pub struct WasmExecutable<E> {
    engine: E,
    options: LaunchOptions,
}

impl<E: Engine> WasmExecutable<E> {
    pub const fn new(engine: E) -> Self {
        Self {
            engine,
            options: LaunchOptions::DEFAULT,
        }
    }

    pub const fn with_options(mut self, options: LaunchOptions) -> Self {
        self.options = options;
        self
    }

    /// Run one guest with an independently owned stop handle. Join this future
    /// before replacing its module or reclaiming its VFS and graphics resources.
    pub fn execute(
        self,
        standard: Standard<'static>,
        arguments: Vec<String>,
        control: Arc<ExecutionControl>,
    ) -> impl Future<Output = core::result::Result<(), core::num::NonZeroUsize>> {
        execute(self.engine, standard, arguments, control, self.options)
    }

    /// Register this value as a Xila executable device.
    pub async fn mount(
        self,
        context: &'static ExecutableContext,
        task: TaskIdentifier,
        path: impl AsRef<Path>,
    ) -> xila::io_error::Result<()> {
        let path = path.as_ref();
        let filesystem = context.virtual_file_system;
        let _ = filesystem.remove(task, path).await;
        filesystem.mount_character_device(task, path, self).await?;
        filesystem
            .set_permissions(task, path, Permissions::EXECUTABLE)
            .await?;
        Ok(())
    }
}

// Core's ExecutableTrait has a static entry point. Register the value through
// the same device command so the entry point owns a copy of its engine.
impl<E: Engine> MountOperations for WasmExecutable<E> {}
impl<E: Engine> DirectCharacterDevice for WasmExecutable<E> {}

impl<E: Engine> DirectBaseOperations for WasmExecutable<E> {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        ready(|| Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        ready(|| Err(xila::io_error::Kind::Unsupported))
    }

    fn control(
        &self,
        _: &mut core::task::Context<'_>,
        command: ControlCommandIdentifier,
        _: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        ready(|| {
            if command != GET_MAIN_FUNCTION::IDENTIFIER {
                return Err(xila::io_error::Kind::Unsupported);
            }
            let output = GET_MAIN_FUNCTION::cast_output(output)?;
            let executable = *self;
            let main: MainFunction = Some(Box::new(move |context, mut standard, arguments| {
                standard.context = context;
                Box::pin(executable.execute(standard, arguments, Arc::default()))
            }));
            *output = main.into();
            Ok(())
        })
    }
}
