use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::num::{NonZeroU32, NonZeroUsize};

use getargs_derive::GetArgs;
use portable_atomic_util::Arc;
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, Kind, PACKAGE_NAME_PREFIX, Path},
    log,
    virtual_file_system::File,
};

use super::{
    CallStatus, Engine, EngineSettings, Error, ExecutionControl, GuestLaunch, Result, Translation,
    integrity::{self, ModuleBytes},
    limits::{Limit, allocate_source, check_source_size},
};

#[cfg(test)]
mod parser_tests {
    use super::{WasmArguments, split_guest_arguments};
    use alloc::{
        string::{String, ToString},
        vec,
    };

    #[test]
    fn defaults_preserve_existing_behavior() {
        let parsed = WasmArguments::from_args(["app.wasm"].into_iter()).unwrap();
        assert_eq!(parsed.path, "app.wasm");
        assert_eq!(parsed.stack_size, None);
        assert_eq!(parsed.instruction_limit, None);
        assert_eq!(parsed.translation, None);
    }

    #[test]
    fn selects_the_translation_mode() {
        for (value, expected) in [
            ("eager", super::Translation::Eager),
            ("lazy", super::Translation::Lazy),
        ] {
            let parsed =
                WasmArguments::from_args(["--translation", value, "app.wasm"].into_iter()).unwrap();
            assert_eq!(parsed.translation, Some(expected));
        }
        assert!(
            WasmArguments::from_args(["--translation", "later", "app.wasm"].into_iter()).is_err()
        );
    }

    #[test]
    fn preserves_named_limits_and_inferred_short_flags() {
        for stack in ["--stack-size", "-s"] {
            let parsed = WasmArguments::from_args(
                [stack, "8192", "--instruction-limit", "42", "app.wasm"].into_iter(),
            )
            .unwrap();
            assert_eq!(parsed.stack_size, Some(8192));
            assert_eq!(parsed.instruction_limit.unwrap().get(), 42);
        }
    }

    #[test]
    fn developer_mode_is_off_unless_requested() {
        let parsed = WasmArguments::from_args(["app.wasm"].into_iter()).unwrap();
        assert!(!parsed.developer_mode);
        let parsed =
            WasmArguments::from_args(["--developer-mode", "/temporary/app.wasm"].into_iter())
                .unwrap();
        assert!(parsed.developer_mode);
        assert_eq!(parsed.path, "/temporary/app.wasm");
    }

    #[test]
    fn rejects_invalid_instruction_limit() {
        for value in ["0", "many", "4294967296"] {
            let error =
                WasmArguments::from_args(["--instruction-limit", value, "app.wasm"].into_iter())
                    .err()
                    .unwrap();
            assert!(
                matches!(error, getargs_derive::Error::InvalidValue { value: actual, .. } if actual == value)
            );
        }
    }

    #[test]
    fn generated_help_and_version_do_not_require_a_path() {
        let error = WasmArguments::from_args(["--help"].into_iter())
            .err()
            .unwrap();
        assert!(error.is_help());
        assert!(error.to_string().contains("Usage: wasm"));
        let error = WasmArguments::from_args(["--version"].into_iter())
            .err()
            .unwrap();
        assert!(error.is_version());
    }

    #[test]
    fn legacy_install_hook_is_not_supported() {
        assert!(WasmArguments::from_args(["--install", "app.wasm"].into_iter()).is_err());
    }

    #[test]
    fn separates_guest_arguments_from_wasm_runner_options() {
        let arguments = vec![
            "--instruction-limit".to_string(),
            "42".to_string(),
            "/application/app.wasm".to_string(),
            "--".to_string(),
            "first".to_string(),
            "--guest-option".to_string(),
        ];
        let (runner, guest) = split_guest_arguments(&arguments);
        assert_eq!(runner.len(), 3);
        assert_eq!(
            guest,
            &[String::from("first"), String::from("--guest-option")]
        );
        let parsed =
            WasmArguments::from_args(runner.iter().map(|argument| argument.as_str())).unwrap();
        assert_eq!(parsed.path, "/application/app.wasm");
    }

    #[test]
    fn guest_exit_status_preserves_representable_codes() {
        assert!(super::guest_exit_status(0).is_ok());
        assert_eq!(super::guest_exit_status(7).unwrap_err().get(), 7);
        assert_eq!(super::guest_exit_status(300).unwrap_err().get(), 255);
    }
}

#[derive(GetArgs)]
#[command(name = "wasm", about = "Run a WebAssembly executable.", version)]
struct WasmArguments<'a> {
    /// Path to the executable in the Xila filesystem.
    path: &'a str,
    /// Interpreter stack size in bytes (WAMR).
    #[arg(short = 's', long)]
    stack_size: Option<usize>,
    /// Maximum number of instructions per execution slice.
    #[arg(long)]
    instruction_limit: Option<NonZeroU32>,
    /// Run an executable outside installed packages without integrity verification.
    /// Installed package executables are always verified.
    #[arg(long = "developer-mode")]
    developer_mode: bool,
    /// When to translate functions: all while loading, or each at its first call.
    #[arg(long, value_enum)]
    translation: Option<Translation>,
}

/// Options supplied by trusted native launchers for one guest.
#[derive(Clone, Copy)]
pub struct LaunchOptions {
    /// Largest module file to read, in bytes.
    pub source_limit: usize,
    /// Largest linear memory block to reserve for the guest, in bytes.
    pub memory_limit: usize,
    /// Extra bytes for guests without a declared memory maximum.
    pub memory_growth_allowance: usize,
    /// Maximum number of elements in each guest table.
    pub table_element_limit: usize,
    /// Grant access to per-task counters.
    #[cfg(feature = "task_metrics")]
    pub allow_per_task_metrics: bool,
    /// Minimum monotonic interval between successful samples for this guest.
    #[cfg(feature = "task_metrics")]
    pub task_metrics_interval_milliseconds: u32,
}

impl LaunchOptions {
    pub const DEFAULT: Self = Self::with_limits(
        super::DEFAULT_SOURCE_LIMIT,
        super::DEFAULT_MEMORY_LIMIT,
        super::DEFAULT_MEMORY_GROWTH_ALLOWANCE,
        super::DEFAULT_TABLE_ELEMENT_LIMIT,
    );

    /// Default options with the given byte limits and table element limit.
    pub const fn with_limits(
        source_limit: usize,
        memory_limit: usize,
        memory_growth_allowance: usize,
        table_element_limit: usize,
    ) -> Self {
        Self {
            source_limit,
            memory_limit,
            memory_growth_allowance,
            table_element_limit,
            #[cfg(feature = "task_metrics")]
            allow_per_task_metrics: false,
            #[cfg(feature = "task_metrics")]
            task_metrics_interval_milliseconds: super::DEFAULT_TASK_METRICS_INTERVAL_MILLISECONDS,
        }
    }
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Write one line to a standard stream. A failure does not change the result
/// of the command.
async fn write_line(file: &mut File<'_>, line: &str) {
    let _ = file.write_line(line.as_bytes()).await;
}

/// The streams are in a block of their own: this future exists as long as the
/// guest, and an async function stores its arguments two times.
pub(super) fn execute<E: Engine>(
    engine: E,
    standard: Standard<'static>,
    arguments: Vec<String>,
    control: Arc<ExecutionControl>,
    options: LaunchOptions,
) -> impl Future<Output = core::result::Result<(), NonZeroUsize>> {
    execute_body(engine, Box::new(standard), arguments, control, options)
}

async fn execute_body<E: Engine>(
    engine: E,
    mut standard: Box<Standard<'static>>,
    arguments: Vec<String>,
    control: Arc<ExecutionControl>,
    options: LaunchOptions,
) -> core::result::Result<(), NonZeroUsize> {
    // - Admission: guests are untrusted, so they never run with an identity
    //   that a launcher granted, such as the Shell's `sudo`. Core marks the
    //   task launched with that identity and every task it starts, and the
    //   mark cannot be cleared, so this covers the runner given to `sudo` as
    //   well as any native program that `sudo` ran and its descendants. A
    //   task whose mark cannot be read is refused too.
    let task_manager = standard.context.task_manager;
    let task = task_manager.get_current_task_identifier().await;
    if !matches!(task_manager.is_identity_granted(task), Ok(false)) {
        log::warning!("WebAssembly guest refused: the task runs with a granted identity");
        write_line(
            standard.error(),
            "Error: WebAssembly guests do not run with an identity granted by sudo",
        )
        .await;
        return Err(NonZeroUsize::new(1).unwrap());
    }

    let (runtime_arguments, guest_arguments) = split_guest_arguments(&arguments);
    let arguments = match WasmArguments::from_args(runtime_arguments.iter().map(|s| s.as_str())) {
        Ok(args) => args,
        Err(error) if error.is_help() || error.is_version() => {
            write_line(standard.out(), &error.to_string()).await;
            return Ok(());
        }
        Err(e) => {
            write_line(standard.error(), &format!("Error parsing arguments: {e}")).await;
            return Err(NonZeroUsize::new(1).unwrap());
        }
    };

    // The guest owns the streams. The runner keeps an error stream of its own to
    // report a failure.
    let mut error_stream = match launch_step(standard.standard_error.duplicate()).await {
        Ok(stream) => stream,
        Err(error) => {
            write_line(standard.error(), &error_message::<E>(&error.into())).await;
            return Err(NonZeroUsize::new(1).unwrap());
        }
    };

    let path = arguments.path;
    match main_inner(
        engine,
        task,
        standard,
        arguments,
        guest_arguments.to_vec(),
        control,
        options,
    )
    .await
    {
        Ok(()) | Err(Error::Runtime(0)) => Ok(()),
        Err(Error::Runtime(code)) => guest_exit_status(code),
        Err(Error::Interrupted) => Err(NonZeroUsize::new(1).unwrap()),
        Err(Error::Integrity(error)) => {
            write_line(
                &mut error_stream,
                &format!("wasm: refusing to run {path}: {error}"),
            )
            .await;
            Err(NonZeroUsize::new(1).unwrap())
        }
        Err(Error::Limit(error)) => {
            write_line(
                &mut error_stream,
                &format!("wasm: refusing to run {path}: {error}"),
            )
            .await;
            Err(NonZeroUsize::new(1).unwrap())
        }
        Err(error) => {
            write_line(&mut error_stream, &error_message::<E>(&error)).await;
            Err(NonZeroUsize::new(1).unwrap())
        }
    }
}

fn error_message<E: Engine>(error: &Error) -> String {
    if E::DEBUG_ERRORS {
        format!("Error: {error:?}")
    } else {
        format!("Error: {error}")
    }
}

fn guest_exit_status(code: i32) -> core::result::Result<(), NonZeroUsize> {
    if code == 0 {
        Ok(())
    } else {
        Err(NonZeroUsize::new(code.clamp(1, 255) as usize).unwrap())
    }
}

fn split_guest_arguments(arguments: &[String]) -> (&[String], &[String]) {
    match arguments.iter().position(|argument| argument == "--") {
        Some(separator) => (&arguments[..separator], &arguments[separator + 1..]),
        None => (arguments, &[]),
    }
}

async fn read_file(
    path: &str,
    maximum_size: usize,
    source_headroom: usize,
    context: &'static ExecutableContext,
) -> Result<Vec<u8>> {
    let virtual_file_system = context.virtual_file_system;

    let task = context.task_manager.get_current_task_identifier().await;

    let path = Path::new(path);

    let statistics = virtual_file_system.get_statistics(&path).await?;

    if statistics.kind != Kind::File {
        return Err(Error::NotAWasmFile);
    }

    // Check the size before allocating, then read at most that many bytes:
    // a file that grows after the check cannot enlarge the buffer.
    let length = check_source_size(statistics.size, maximum_size)?;
    let mut buffer = allocate_source(length, source_headroom)?;
    buffer.resize(length, 0);

    let mut file = File::open(virtual_file_system, task, &path, AccessFlags::Read.into()).await?;
    let result = read_up_to_file_size(&mut file, &mut buffer).await;
    let closed = file.close(virtual_file_system).await;
    let length = result?;
    closed?;
    buffer.truncate(length);

    Ok(buffer)
}

/// Fill `buffer` from `file` and return the bytes read. A shorter file is
/// accepted. A longer file is refused.
async fn read_up_to_file_size(file: &mut File<'_>, buffer: &mut [u8]) -> Result<usize> {
    let mut received = 0;
    while received < buffer.len() {
        let count = file.read(&mut buffer[received..]).await?;
        if count == 0 {
            return Ok(received);
        }
        received += count;
    }
    let mut probe = [0_u8; 1];
    if file.read(&mut probe).await? != 0 {
        return Err(Limit::SourceGrew.into());
    }
    Ok(received)
}

#[cfg(test)]
mod source_tests {
    extern crate std;
    use super::*;
    use xila::task;

    #[task::test]
    async fn refuses_source_larger_than_reported_size() {
        use alloc::boxed::Box;

        let task_manager = task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let root =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let file_system = xila::virtual_file_system::initialize(
            task_manager,
            users_manager,
            time_manager,
            root,
            1,
        )
        .unwrap();
        let file_system = &file_system;
        let task = task_manager.get_current_task_identifier().await;
        let path = "/growing.wasm";
        File::write_to_path(file_system, task, path, b"ab")
            .await
            .unwrap();

        let mut file = File::open(file_system, task, path, AccessFlags::Read.into())
            .await
            .unwrap();
        // The file now has two bytes. The earlier size check made room for one.
        let mut source = [0; 1];
        let result = read_up_to_file_size(&mut file, &mut source).await;
        file.close(file_system).await.unwrap();
        assert!(matches!(result, Err(Error::Limit(Limit::SourceGrew))));
    }
}

/// Read the bytes to compile under the integrity policy described in
/// [`integrity`]: installed package executables are always verified against
/// their installed manifest; other executables need developer mode.
async fn read_executable(
    path: &str,
    developer_mode: bool,
    maximum_size: usize,
    source_headroom: usize,
    context: &'static ExecutableContext,
    #[cfg(feature = "code_store")] lookup: Option<super::CodeStoreLookup>,
) -> Result<ModuleBytes> {
    match integrity::classify(path)? {
        integrity::Origin::Package {
            identifier,
            executable,
        } => {
            let task = context.task_manager.get_current_task_identifier().await;
            let source = integrity::read_package_source(
                context.virtual_file_system,
                task,
                identifier,
                executable,
                maximum_size,
                source_headroom,
                #[cfg(feature = "code_store")]
                lookup,
            )
            .await?;
            // The user sees this name as the source of a message, so only a
            // verified package gets it. Other executables keep the name of the
            // runtime.
            context
                .task_manager
                .set_name(task, [PACKAGE_NAME_PREFIX, identifier].concat())?;
            Ok(source)
        }
        integrity::Origin::Unmanaged if developer_mode => {
            log::warning!("Running unverified WebAssembly executable {path} in developer mode");
            read_file(path, maximum_size, source_headroom, context)
                .await
                .map(ModuleBytes::File)
        }
        integrity::Origin::Unmanaged => Err(integrity::IntegrityError::Unmanaged.into()),
    }
}

// Keep the file operation code out of the launch future's poll function.
#[inline(never)]
fn poll_launch_io<F: Future>(
    operation: core::pin::Pin<&mut F>,
    context: &mut core::task::Context<'_>,
) -> core::task::Poll<F::Output> {
    operation.poll(context)
}

/// Run a step of the launch in a block of its own, which is free at the end of
/// the step. The future of the runner exists as long as the guest.
fn launch_step<F: Future>(operation: F) -> impl Future<Output = F::Output> {
    let mut operation = Box::pin(operation);
    core::future::poll_fn(move |context| poll_launch_io(operation.as_mut(), context))
}

/// Move the value out and free its block. A move out of a box alone keeps the block until
/// the box leaves its scope.
#[expect(clippy::boxed_local, reason = "the function frees the box")]
fn unbox<T>(value: Box<T>) -> T {
    *value
}

async fn main_inner<E: Engine>(
    engine: E,
    task: xila::task::TaskIdentifier,
    standard: Box<Standard<'static>>,
    arguments: WasmArguments<'_>,
    guest_arguments: Vec<String>,
    control: Arc<ExecutionControl>,
    options: LaunchOptions,
) -> Result<()> {
    let context = standard.context;
    let path = arguments.path;
    let defaults = engine.settings();
    let settings = EngineSettings {
        stack_size: arguments.stack_size.unwrap_or(defaults.stack_size),
        instruction_limit: arguments
            .instruction_limit
            .unwrap_or(defaults.instruction_limit),
        translation: arguments.translation.unwrap_or(defaults.translation),
    };

    #[cfg(feature = "code_store")]
    let mut lookup = engine.code_store();
    #[cfg_attr(not(feature = "code_store"), allow(clippy::never_loop))]
    loop {
        // Refuse an executable before provisioning anything on its behalf.
        let source = launch_step(read_executable(
            path,
            arguments.developer_mode,
            options.source_limit,
            E::SOURCE_HEADROOM,
            context,
            #[cfg(feature = "code_store")]
            lookup.take(),
        ))
        .await?;
        #[cfg(feature = "code_store")]
        let stored = matches!(source, ModuleBytes::Stored(_));
        let (runtime, source) = match source {
            ModuleBytes::File(bytes) => engine.prepare(bytes, options, settings)?,
            #[cfg(feature = "code_store")]
            ModuleBytes::Stored(module) => {
                let Ok(prepared) = engine.prepare_stored(module, options, settings) else {
                    super::code_store::warn_refused(path);
                    continue;
                };
                prepared
            }
        };
        let mut module = match engine.load(&runtime, source, options).await {
            Ok(module) => module,
            // Drop the lease before opening and verifying the file again.
            // Never retry after instantiation can have caused side effects.
            #[cfg(feature = "code_store")]
            Err(_) if stored => {
                super::code_store::warn_refused(path);
                continue;
            }
            Err(error) => return Err(error),
        };

        // Application directory provisioning is a convenience for the Wasm runner,
        // not a VFS permission override. The filesystem enforces ordinary UID/GID
        // and mode bits. Core does not discover or identify application bundles.
        let application_name = if let Some(rest) = path.strip_prefix("/applications/bundles/") {
            rest.split('/').next()
        } else {
            path.strip_prefix("/applications/executables/")
                .and_then(|file| file.rsplit('/').next())
                .map(|name| name.strip_suffix(".wasm").unwrap_or(name))
        }
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 96
                && !matches!(*name, "." | "..")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        });
        if let Some(application_name) = application_name {
            let user = context.task_manager.get_user(task)?;
            // The directory lives in the home recorded in the user's account.
            let application_directory = launch_step(
                context
                    .virtual_file_system
                    .ensure_user_application_directories(task, user, application_name),
            )
            .await?;
            let configuration = application_directory
                .clone()
                .append("configuration")
                .ok_or(Error::InvalidPath)?;
            let data = application_directory
                .clone()
                .append("data")
                .ok_or(Error::InvalidPath)?;
            let cache = application_directory
                .append("cache")
                .ok_or(Error::InvalidPath)?;
            context.task_manager.set_environment_variables(
                task,
                &[
                    ("XILA_APPLICATION_CONFIGURATION", configuration.as_str()),
                    ("XILA_APPLICATION_DATA", data.as_str()),
                    ("XILA_APPLICATION_CACHE", cache.as_str()),
                ],
            )?;
        }

        let launch = GuestLaunch {
            standard: unbox(standard),
            task,
            control,
            options,
            settings,
            path,
            arguments: guest_arguments,
        };
        let mut instance = launch_step(engine.instantiate(&mut module, launch)).await?;
        let mut status = engine.call(&mut instance).await?;
        while let CallStatus::Suspended(continuation) = status {
            status = engine.resume(&mut instance, continuation).await?;
        }
        return Ok(());
    }
}
