#![no_std]
extern crate alloc;
#[cfg(test)]
extern crate std;
xila::internationalization::i18n!("locales");

use alloc::{
    borrow::ToOwned,
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use core::num::NonZeroUsize;
use xila::{
    executable::{self, ExecutableTrait, Standard},
    file_system::{AccessFlags, Path, PathOwned, character_device::IS_A_TERMINAL},
    task::TaskIdentifier,
    virtual_file_system::File,
};
#[cfg(feature = "account-commands")]
mod accounts;
mod commands;
#[cfg(feature = "completion")]
mod completion;
mod error;
mod execution;
#[cfg(feature = "line-editing")]
mod interactive;
#[cfg(feature = "line-editing")]
mod line_editor;
#[cfg(all(test, feature = "mqtt-command"))]
mod mqtt_tests;
mod parser;
mod resolver;
#[cfg(feature = "line-editing")]
mod screen;
mod sudo;
mod tokenizer;
#[cfg(all(test, feature = "wifi-command"))]
mod wifi_tests;
use commands::{StopRequest, paths::join_path};
pub use error::*;
pub use sudo::SUDO_USER_VARIABLE;

const SCRIPT_DEPTH_VARIABLE: &str = "XILA_SHELL_DEPTH";
const MAX_SHELL_DEPTH: usize = 4;
/// Bound on how long a blocked read delays noticing a termination request.
const SIGNAL_POLL_INTERVAL: core::time::Duration = core::time::Duration::from_millis(100);

/// Read one input byte while checking for a task termination request.
async fn read_input_byte(
    standard: &mut Standard<'_>,
    task: TaskIdentifier,
    byte: &mut [u8; 1],
) -> core::result::Result<Option<usize>, xila::io_error::Kind> {
    use embassy_futures::select::{Either, select};
    let manager = standard.context.task_manager;
    loop {
        if xila::lifecycle::tasks::termination_requested(manager, task).await {
            return Ok(None);
        }
        match select(
            standard.input().read(byte),
            xila::task::Manager::sleep(SIGNAL_POLL_INTERVAL),
        )
        .await
        {
            Either::First(result) => return result.map(Some),
            Either::Second(()) => {}
        }
    }
}

pub struct Shell {
    context: &'static executable::ExecutableContext,
    task: TaskIdentifier,
    standard: Standard<'static>,
    current_directory: PathOwned,
    running: bool,
    #[cfg(feature = "terminal-interrupt")]
    // None outside a submitted line. Otherwise record whether any
    // foreground pipeline on this line selected the terminal.
    terminal_selected: Option<bool>,
    user: String,
    host: String,
    last_status: usize,
    background_jobs: Vec<xila::task::JoinHandle<usize>>,
}
pub struct ShellExecutable;

/// Reused per built-in, bounded even if a Display implementation emits large text.
#[derive(Default)]
struct OutputBuffer(String);
impl core::fmt::Write for OutputBuffer {
    fn write_str(&mut self, value: &str) -> core::fmt::Result {
        if self.0.len() + value.len() > execution::MAX_EXPANDED_BYTES {
            return Err(core::fmt::Error);
        }
        self.0.push_str(value);
        Ok(())
    }
}
impl OutputBuffer {
    // Keep one copy of the poll function for all formatted writes.
    #[inline(never)]
    fn write(
        &mut self,
        file: &mut xila::virtual_file_system::File<'_>,
        arguments: core::fmt::Arguments<'_>,
    ) -> xila::shared::future::SingleCopy<impl Future<Output = Result<()>>> {
        xila::shared::future::single_copy(self.write_body(file, arguments))
    }
    async fn write_body(
        &mut self,
        file: &mut xila::virtual_file_system::File<'_>,
        arguments: core::fmt::Arguments<'_>,
    ) -> Result<()> {
        self.0.clear();
        core::fmt::write(self, arguments)?;
        execution::write_all(file, self.0.as_bytes()).await
    }
}
struct CommandContext<'a> {
    shell: &'a mut Shell,
    output: OutputBuffer,
}
impl<'a> CommandContext<'a> {
    fn new(shell: &'a mut Shell) -> Self {
        Self {
            shell,
            output: OutputBuffer::default(),
        }
    }
    fn executable_context(&self) -> &'static executable::ExecutableContext {
        self.shell.context
    }
    fn task_id(&self) -> TaskIdentifier {
        self.shell.task
    }
    fn stop_request(&self) -> StopRequest {
        StopRequest::new(self.shell.context.task_manager, self.shell.task)
    }
    fn current_directory(&self) -> &Path {
        &self.shell.current_directory
    }
    fn set_current_directory(&mut self, directory: PathOwned) {
        self.shell.current_directory = directory;
    }
    fn stop(&mut self) {
        self.shell.running = false;
    }
    async fn write_out_fmt(&mut self, arguments: core::fmt::Arguments<'_>) -> Result<()> {
        self.output
            .write(self.shell.standard.out(), arguments)
            .await
    }
    /// Write a line that contains the name of an entry. A terminal gets a question
    /// mark for each control character, as `ls -q` does. Another output, such as a
    /// file or a pipe, gets the name as it is, so that a script can use it.
    async fn write_out_name(&mut self, line: core::fmt::Arguments<'_>) -> Result<()> {
        let mut line = alloc::format!("{line}");
        if self.standard().out().control(IS_A_TERMINAL, &()).await == Ok(1) {
            line = line.replace(char::is_control, "?");
        }
        self.write_out_line(line.as_bytes()).await
    }
    async fn write_out(&mut self, buffer: &[u8]) -> Result<()> {
        execution::write_all(self.shell.standard.out(), buffer).await
    }
    async fn write_out_line(&mut self, buffer: &[u8]) -> Result<()> {
        self.write_out(buffer).await?;
        self.write_out(b"\n").await
    }
    fn standard(&mut self) -> &mut Standard<'static> {
        &mut self.shell.standard
    }
}
impl ExecutableTrait for ShellExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(main(standard, arguments))
    }
}
/// Capture the shell directly. The entry future would otherwise keep space
/// for the standard streams both here and in the shell (Core issue 1353).
pub fn main(
    standard: Standard<'static>,
    arguments: Vec<String>,
) -> impl Future<Output = core::result::Result<(), NonZeroUsize>> {
    let mut shell = Shell::uninitialized(standard);
    async move {
        shell.initialize().await;
        shell.main(arguments).await
    }
}
impl Shell {
    /// Build a shell for the standard streams of the current task.
    pub fn new(standard: Standard<'static>) -> impl Future<Output = Self> {
        let mut shell = Self::uninitialized(standard);
        async move {
            shell.initialize().await;
            shell
        }
    }

    // The executor can create the future in a different task. Only the
    // first poll can supply the task identifier and its working directory.
    // Call initialize before using either field.
    fn uninitialized(standard: Standard<'static>) -> Self {
        Self {
            context: standard.context,
            standard,
            task: TaskIdentifier::new(TaskIdentifier::MAXIMUM),
            current_directory: PathOwned::new_with_capacity(0),
            running: true,
            #[cfg(feature = "terminal-interrupt")]
            terminal_selected: None,
            user: String::new(),
            host: String::new(),
            last_status: 0,
            background_jobs: Vec::new(),
        }
    }

    async fn initialize(&mut self) {
        let manager = self.context.task_manager;
        self.task = manager.get_current_task_identifier().await;
        self.current_directory = manager
            .get_environment_variable(self.task, "Current_directory")
            .ok()
            .and_then(|value| PathOwned::new(value.get_value().to_string()))
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| Path::ROOT.to_owned());
    }
    async fn diagnostic(&mut self, error: impl core::fmt::Display) {
        let _ = OutputBuffer::default()
            .write(self.standard.error(), format_args!("{error}\n"))
            .await;
    }
    /// Read one input byte, or `None` once this task was asked to terminate.
    ///
    /// Task signals have no wakeup yet, so a pending read is raced against a
    /// bounded sleep and the signal is checked between attempts. Dropping a
    /// pending device read is cancellation safe under the VFS I/O contract.
    async fn read_input_byte(&mut self, byte: &mut [u8; 1]) -> Result<Option<usize>> {
        read_input_byte(&mut self.standard, self.task, byte)
            .await
            .map_err(Error::FailedToReadFile)
    }

    async fn main_stream(&mut self) -> Result<()> {
        let mut input = Vec::with_capacity(64);
        while self.running {
            let _ = OutputBuffer::default()
                .write(
                    self.standard.out(),
                    format_args!("{}@{}:{}$ ", self.user, self.host, self.current_directory),
                )
                .await;
            let _ = self.standard.out().flush().await;
            input.clear();
            let mut oversized = false;
            let mut end_of_input = false;
            loop {
                let mut byte = [0u8; 1];
                let Some(count) = self.read_input_byte(&mut byte).await? else {
                    self.running = false;
                    return Ok(());
                };
                if count == 0 {
                    end_of_input = true;
                    break;
                }
                if byte[0] == b'\n' {
                    break;
                }
                if input.len() == tokenizer::MAX_INPUT_BYTES {
                    oversized = true;
                }
                if !oversized {
                    input.push(byte[0]);
                }
            }
            if oversized {
                self.last_status = 2;
                self.diagnostic(xila::internationalization::t!(
                    "execution.errors.command_line_too_long"
                ))
                .await;
                continue;
            }
            match core::str::from_utf8(&input) {
                Ok(source) => {
                    // The idle future reserves space for its largest await (applications#398).
                    if let Err(error) = Box::pin(self.execute_submitted(source)).await {
                        self.last_status = 2;
                        self.diagnostic(error).await;
                    }
                }
                Err(_) => {
                    self.last_status = 2;
                    self.diagnostic(xila::internationalization::t!("errors.invalid_utf_8_input"))
                        .await;
                }
            }
            if end_of_input {
                self.running = false;
            }
        }
        Ok(())
    }
    pub async fn main(&mut self, arguments: Vec<String>) -> core::result::Result<(), NonZeroUsize> {
        let manager = self.context.task_manager;
        self.user = match manager.get_environment_variable(self.task, "User") {
            Ok(user) => user.get_value().to_string(),
            Err(_) if !arguments.is_empty() => self
                .context
                .users_manager
                .get_user_name(
                    manager
                        .get_user(self.task)
                        .map_err(Error::FailedToSetTaskUser)?,
                )
                .map_err(|_| Error::FailedToGetTaskIdentifier)?,
            Err(_) => loop {
                // Keep the login state out of the idle future (applications#491).
                // Each attempt allocates it and frees it before the next one.
                match Box::pin(self.authenticate()).await {
                    Ok(Some(user)) => break user,
                    Ok(None) => return Ok(()),
                    // Echo could not be turned off, so the password line was
                    // left unread. Prompting again would read a password typed
                    // ahead as the next user name, with echo on, and discarding
                    // the line would echo it too: end the session instead.
                    Err(error @ Error::FailedToHidePassword(_)) => {
                        self.diagnostic(&error).await;
                        let _ = self.standard.error().flush().await;
                        return Err(error.into());
                    }
                    #[cfg(feature = "console-management")]
                    Err(Error::ConsoleManagement(hello)) => {
                        if let Err(error) = Box::pin(self.manage_console(hello)).await {
                            self.diagnostic(error).await;
                        }
                        // As after a command. Before the session, the read of
                        // the prompt sees the stop request.
                        if self.must_stop() {
                            return Err(commands::STOPPED_STATUS);
                        }
                    }
                    Err(error) => self.diagnostic(error).await,
                }
            },
        };
        self.host = manager
            .get_environment_variable(self.task, "Host")
            .map_err(|_| Error::FailedToGetPath)?
            .get_value()
            .to_string();
        let mut depth_changed = false;
        let previous_depth = if arguments.is_empty() {
            None
        } else {
            manager
                .get_environment_variable(self.task, SCRIPT_DEPTH_VARIABLE)
                .ok()
        };
        if !arguments.is_empty() {
            let depth = previous_depth
                .as_ref()
                .and_then(|value| value.get_value().parse::<usize>().ok())
                .unwrap_or(0);
            if depth >= MAX_SHELL_DEPTH {
                self.last_status = 2;
                let error =
                    xila::internationalization::t!("errors.maximum_nested_shell_depth_exceeded");
                if arguments[0] == "-s" && arguments.len() == 2 {
                    self.script_diagnostic(&arguments[1], None, error).await;
                } else {
                    self.diagnostic(error).await;
                }
            } else if manager
                .set_environment_variable(
                    self.task,
                    SCRIPT_DEPTH_VARIABLE,
                    &(depth + 1).to_string(),
                )
                .is_err()
            {
                self.last_status = 1;
                let error =
                    xila::internationalization::t!("errors.failed_to_set_shell_nesting_depth");
                if arguments[0] == "-s" && arguments.len() == 2 {
                    self.script_diagnostic(&arguments[1], None, error).await;
                } else {
                    self.diagnostic(error).await;
                }
            } else {
                depth_changed = true;
                // Keep argument execution out of the idle future (applications#398).
                Box::pin(async {
                    if arguments[0] == "-s" {
                        if arguments.len() != 2 {
                            self.diagnostic(xila::internationalization::t!(
                                "help.run_script_usage"
                            ))
                            .await;
                            self.last_status = 2;
                        } else {
                            self.last_status = self.run_script(&arguments[1]).await;
                        }
                    } else if arguments[0] == "-c" {
                        if arguments.len() != 2 {
                            self.diagnostic(xila::internationalization::t!(
                                "help.execute_command_usage"
                            ))
                            .await;
                            self.last_status = 2;
                        } else if let Err(error) = self.execute_line(&arguments[1]).await {
                            self.last_status = 2;
                            self.diagnostic(error).await;
                        }
                    } else {
                        // Already separated arguments remain literal; do not parse
                        // caller-provided data as shell syntax.
                        self.last_status = self.run_arguments(&arguments).await;
                    }
                })
                .await;
            }
        } else {
            #[cfg(feature = "line-editing")]
            self.main_interactive().await?;
            #[cfg(not(feature = "line-editing"))]
            self.main_stream().await?;
        }
        // Keep task/stream ownership explicit; an interactive prompt is free while jobs run.
        for job in self.background_jobs.drain(..) {
            job.join().await;
        }
        if self.standard.out().flush().await.is_err()
            || self.standard.error().flush().await.is_err()
        {
            self.last_status = 1;
        }
        if depth_changed {
            let result = match previous_depth {
                Some(value) => manager.set_environment_variable(
                    self.task,
                    SCRIPT_DEPTH_VARIABLE,
                    value.get_value(),
                ),
                None => manager.remove_environment_variable(self.task, SCRIPT_DEPTH_VARIABLE),
            };
            if result.is_err() {
                self.last_status = 1;
            }
        }
        match NonZeroUsize::new(self.last_status) {
            Some(status) => Err(status),
            None => Ok(()),
        }
    }

    async fn run_script(&mut self, script_path: &str) -> usize {
        self.last_status = 0;
        let path = join_path(&self.current_directory, script_path);
        let mut file = match File::open(
            self.context.virtual_file_system,
            self.task,
            &path,
            AccessFlags::Read.into(),
        )
        .await
        {
            Ok(file) => file,
            Err(error) => {
                self.script_diagnostic(script_path, None, Error::FailedToOpenFile(error))
                    .await;
                return 1;
            }
        };

        let mut line = Vec::with_capacity(tokenizer::MAX_INPUT_BYTES + 1);
        let mut line_number = 1;
        loop {
            line.clear();
            match Self::read_script_line(&mut file, &mut line).await {
                Ok(false) => break,
                Ok(true) => {}
                Err(error) => {
                    self.last_status = 2;
                    self.script_diagnostic(&path, Some(line_number), error)
                        .await;
                    break;
                }
            }

            let source = match core::str::from_utf8(&line) {
                Ok(source) => source,
                Err(_) => {
                    self.last_status = 2;
                    self.script_diagnostic(
                        &path,
                        Some(line_number),
                        xila::internationalization::t!("errors.invalid_utf_8_input"),
                    )
                    .await;
                    break;
                }
            };
            if let Err(error) = self.execute_line(source).await {
                self.last_status = 2;
                self.script_diagnostic(&path, Some(line_number), error)
                    .await;
                break;
            }
            if !self.running {
                break;
            }
            if self.must_stop() {
                break;
            }
            line_number += 1;
        }

        if let Err(error) = file.close(self.context.virtual_file_system).await {
            self.last_status = 2;
            self.script_diagnostic(&path, Some(line_number), Error::FailedToReadFile(error))
                .await;
        }
        self.last_status
    }

    async fn read_script_line(file: &mut File<'_>, line: &mut Vec<u8>) -> Result<bool> {
        loop {
            let mut byte = [0; 1];
            let count = file
                .read(&mut byte)
                .await
                .map_err(Error::FailedToReadFile)?;
            if count == 0 {
                return if line.is_empty() {
                    Ok(false)
                } else if line.len() > tokenizer::MAX_INPUT_BYTES {
                    Err(Error::LineTooLong)
                } else {
                    Ok(true)
                };
            }
            if byte[0] == b'\n' {
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return if line.len() > tokenizer::MAX_INPUT_BYTES {
                    Err(Error::LineTooLong)
                } else {
                    Ok(true)
                };
            }
            if line.len() == tokenizer::MAX_INPUT_BYTES + 1 {
                return Err(Error::LineTooLong);
            }
            line.push(byte[0]);
        }
    }

    async fn script_diagnostic(
        &mut self,
        path: impl core::fmt::Display,
        line: Option<usize>,
        error: impl core::fmt::Display,
    ) {
        let mut output = OutputBuffer::default();
        match line {
            Some(line) => {
                let _ = output
                    .write(
                        self.standard.error(),
                        format_args!("{path}:{line}: {error}\n"),
                    )
                    .await;
            }
            None => {
                let _ = output
                    .write(self.standard.error(), format_args!("{path}: {error}\n"))
                    .await;
            }
        }
    }
}
