use crate::{
    Error, Result, Shell, ShellCommandContext,
    commands::{Arguments, Builtin, Options, Run, dispatch},
    parser, resolver,
    tokenizer::{Kind, Segment, Segments, SyntaxError, Token},
};
use alloc::{
    borrow::ToOwned,
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    executable::Standard,
    file_system::{AccessFlags, CreateFlags, Flags, Path, StateFlags},
    virtual_file_system::File,
};

pub const MAX_EXPANDED_BYTES: usize = 8192;
const PIPE_BYTES: usize = 512;
const MAX_BACKGROUND_JOBS: usize = 8;

#[inline(never)]
pub(crate) fn write_all(
    file: &mut File<'_>,
    bytes: &[u8],
) -> xila::shared::future::SingleCopy<impl Future<Output = Result<()>>> {
    xila::shared::future::single_copy(write_all_body(file, bytes))
}
async fn write_all_body(file: &mut File<'_>, mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let count = file.write(bytes).await.map_err(Error::FailedToWriteFile)?;
        if count == 0 {
            return Err(Error::FailedToWriteFile(xila::io_error::Kind::WriteZero));
        }
        bytes = &bytes[count..];
    }
    Ok(())
}
struct PreparedCommand {
    arguments: Vec<String>,
    standard: Standard<'static>,
}

/// Moves a value out of its heap block and frees the block.
///
/// A task keeps the values that its closure captures until it ends, two times:
/// in the closure and in the future. The streams of a child shell therefore
/// move to its task in a heap block. A plain `*value` in the task moves the
/// streams, but frees the block only at the end of the task.
#[expect(
    clippy::boxed_local,
    reason = "the function exists to free the block of its argument"
)]
fn unbox<T>(value: Box<T>) -> T {
    *value
}

impl Shell {
    // Only the interactive shell owns the terminal. Scripts, pipeline
    // stages and background jobs must not replace its selection.
    #[cfg(feature = "terminal-interrupt")]
    pub(super) async fn execute_submitted(&mut self, source: &str) -> Result<usize> {
        self.terminal_selected = Some(false);
        let result = self.execute_line(source).await;
        // A shell reading a file or pipe must leave a parent interrupt
        // pending so that the next read stops the shell.
        if self.terminal_selected.take() == Some(true)
            && self
                .context
                .task_manager
                .take_interrupt(self.task)
                .unwrap_or(false)
        {
            self.last_status = crate::commands::STOPPED_STATUS.get();
            write_all(self.standard.out(), b"\n").await?;
            return Ok(self.last_status);
        }
        result
    }

    // A nested shell can replace and then clear the selection. The outer
    // shell must select itself before each pipeline, with its own waker.
    #[cfg(feature = "terminal-interrupt")]
    async fn run_selected_pipeline(&mut self, tokens: &[Token<'_>]) -> Result<usize> {
        let selected = self.terminal_selected.is_some() && self.select_terminal(true).await.is_ok();
        let result = self.run_pipeline(tokens).await;
        if selected {
            self.terminal_selected = Some(true);
            self.select_terminal(false)
                .await
                .map_err(Error::FailedToReadFile)?;
        }
        result
    }

    /// Give the interrupts of the terminal to this task, or to no task.
    #[cfg(feature = "terminal-interrupt")]
    pub(super) async fn select_terminal(&mut self, selected: bool) -> xila::io_error::Result<()> {
        use xila::file_system::character_device::SET_FOREGROUND_TASK;
        let generation = if selected {
            self.context
                .task_manager
                .authority(self.task)
                .map_err(|_| xila::io_error::Kind::PermissionDenied)?
                .generation()
        } else {
            0
        };
        self.standard
            .input()
            .control(SET_FOREGROUND_TASK, &generation)
            .await
            .map(|_| ())
    }

    #[cfg(not(feature = "terminal-interrupt"))]
    pub(super) fn execute_submitted<'a>(
        &'a mut self,
        source: &'a str,
    ) -> impl core::future::Future<Output = Result<usize>> + 'a {
        self.execute_line(source)
    }

    /// Execute shell source. Pre-separated executable arguments use a different, literal path.
    pub async fn execute_line(&mut self, source: &str) -> Result<usize> {
        let tokens = parser::parse(source).map_err(Error::Syntax)?;
        let mut offset = 0;
        for job in
            tokens.split_inclusive(|token| matches!(token.kind, Kind::Separator | Kind::Background))
        {
            if !self.running {
                break;
            }
            if self.must_stop() {
                break;
            }
            let delimiter = job
                .last()
                .filter(|token| matches!(token.kind, Kind::Separator | Kind::Background));
            let end = delimiter.map_or(source.len(), |token| token.position);
            let body = if delimiter.is_some() {
                &job[..job.len() - 1]
            } else {
                job
            };
            if delimiter.is_some_and(|token| token.kind == Kind::Background) {
                self.background_jobs.retain(|job| !job.is_finished());
                if self.background_jobs.len() == MAX_BACKGROUND_JOBS {
                    self.last_status = 1;
                    self.diagnostic(xila::internationalization::t!(
                        "errors.too_many_background_jobs"
                    ))
                    .await;
                } else {
                    let source = source[offset..end].to_owned();
                    match self.launch_background(source).await {
                        Ok(job) => {
                            self.background_jobs.push(job);
                            self.last_status = 0;
                        }
                        Err(error) => {
                            self.last_status = 1;
                            self.diagnostic(error).await;
                        }
                    }
                }
            } else {
                self.run_and_or(body).await;
            }
            offset = delimiter.map_or(source.len(), |token| token.position + 1);
        }
        Ok(self.last_status)
    }

    async fn launch_background(&self, source: String) -> Result<xila::task::JoinHandle<usize>> {
        let mut standard = self
            .standard
            .duplicate()
            .await
            .map_err(Error::FailedToOpenFile)?;
        standard.standard_in = File::open(
            self.context.virtual_file_system,
            self.task,
            "/devices/standard_io/null",
            AccessFlags::Read.into(),
        )
        .await
        .map_err(Error::FailedToOpenFile)?;
        let directory = self.current_directory.clone();
        let previous = self.last_status;
        let standard = Box::new(standard);
        self.context
            .task_manager
            .spawn(
                self.task,
                "Shell background command",
                None,
                move |_| async move {
                    let mut child = Shell::new(unbox(standard)).await;
                    child.current_directory = directory;
                    child.last_status = previous;
                    match parser::parse(&source) {
                        Ok(tokens) => child.run_and_or(&tokens).await,
                        Err(error) => child.diagnostic(error.message).await,
                    }
                    child.last_status
                },
            )
            .await
            .map(|(handle, _)| handle)
            .map_err(|_| Error::FailedToExecuteCommand)
    }

    /// Whether a stop request prevents the next command. The status then shows
    /// the stop, also when the command before it succeeded.
    pub(super) fn must_stop(&mut self) -> bool {
        let stop = self.context.task_manager.termination_requested(self.task);
        if stop {
            self.last_status = crate::commands::STOPPED_STATUS.get();
        }
        stop
    }

    async fn run_and_or(&mut self, tokens: &[Token<'_>]) {
        let mut condition = None;
        let mut start = 0;
        for end in 0..=tokens.len() {
            if end != tokens.len() && !matches!(tokens[end].kind, Kind::And | Kind::Or) {
                continue;
            }
            let should_run = match condition {
                Some(Kind::And) => self.last_status == 0,
                Some(Kind::Or) => self.last_status != 0,
                _ => true,
            };
            if should_run && self.running {
                if self.must_stop() {
                    break;
                }
                #[cfg(feature = "terminal-interrupt")]
                let result = self.run_selected_pipeline(&tokens[start..end]).await;
                #[cfg(not(feature = "terminal-interrupt"))]
                let result = self.run_pipeline(&tokens[start..end]).await;
                match result {
                    Ok(status) => self.last_status = status,
                    Err(error) => {
                        self.last_status = 1;
                        self.diagnostic(error).await;
                    }
                }
            }
            condition = tokens.get(end).map(|token| token.kind);
            start = end + 1;
        }
    }

    async fn run_pipeline(&mut self, tokens: &[Token<'_>]) -> Result<usize> {
        if tokens.is_empty() {
            return Ok(self.last_status);
        }
        if tokens.iter().any(|token| token.kind == Kind::Pipe) {
            // Other lines do not reserve space for the stages (applications#398).
            return Box::pin(self.run_stages(tokens)).await;
        }
        let mut standard = self
            .standard
            .duplicate()
            .await
            .map_err(Error::FailedToOpenFile)?;
        let arguments = self.prepare(tokens, &mut standard).await?;
        core::mem::swap(&mut self.standard, &mut standard);
        let mut status = self.run_arguments(&arguments).await;
        if self.standard.out().flush().await.is_err()
            || self.standard.error().flush().await.is_err()
        {
            status = 1;
        }
        core::mem::swap(&mut self.standard, &mut standard);
        Ok(status)
    }

    async fn run_stages(&mut self, tokens: &[Token<'_>]) -> Result<usize> {
        let stage_count = tokens
            .iter()
            .filter(|token| token.kind == Kind::Pipe)
            .count()
            + 1;
        let mut prepared = Vec::with_capacity(stage_count);
        let mut input = None;
        for (index, stage) in tokens.split(|token| token.kind == Kind::Pipe).enumerate() {
            let mut standard = self
                .standard
                .duplicate()
                .await
                .map_err(Error::FailedToOpenFile)?;
            if let Some(reader) = input.take() {
                standard.standard_in = reader;
            }
            if index + 1 < stage_count {
                let (reader, writer) = File::create_unnamed_pipe(
                    self.context.virtual_file_system,
                    PIPE_BYTES,
                    StateFlags::from_bits_truncate(0),
                )
                .await
                .map_err(Error::FailedToOpenFile)?;
                standard.standard_out = writer;
                input = Some(reader);
            }
            let arguments = self.prepare(stage, &mut standard).await?;
            prepared.push(PreparedCommand {
                arguments,
                standard,
            });
        }
        let mut handles = Vec::with_capacity(stage_count);
        let mut failure = None;
        for PreparedCommand {
            arguments,
            standard,
        } in prepared
        {
            let directory = self.current_directory.clone();
            let standard = Box::new(standard);
            match self
                .context
                .task_manager
                .spawn(
                    self.task,
                    "Shell pipeline stage",
                    None,
                    move |_| async move {
                        let mut child = Shell::new(unbox(standard)).await;
                        #[cfg(feature = "terminal-interrupt")]
                        if child
                            .context
                            .task_manager
                            .follow_parent_interrupts()
                            .await
                            .is_err()
                        {
                            return 1;
                        }
                        child.current_directory = directory;
                        let mut status = child.run_arguments(&arguments).await;
                        if child.standard.out().flush().await.is_err()
                            || child.standard.error().flush().await.is_err()
                        {
                            status = 1;
                        }
                        status
                    },
                )
                .await
            {
                Ok((handle, _)) => handles.push(handle),
                Err(_) => {
                    failure = Some(Error::FailedToExecuteCommand);
                    break;
                }
            }
        }
        let mut status = 0;
        for handle in handles {
            status = handle.join().await;
        }
        if let Some(error) = failure {
            Err(error)
        } else {
            Ok(status)
        }
    }

    fn expand(&self, raw: &str, used: &mut usize) -> Result<String> {
        let mut value = String::new();
        for part in Segments::new(raw) {
            let variable;
            let status;
            let text = match part.map_err(Error::Syntax)? {
                Segment::Literal(value) => value,
                Segment::Variable(name) => {
                    variable = self
                        .context
                        .task_manager
                        .get_environment_variable(self.task, name)
                        .ok();
                    variable
                        .as_ref()
                        .map_or("", |variable| variable.get_value())
                }
                Segment::Status => {
                    status = self.last_status.to_string();
                    &status
                }
            };
            if *used + text.len() > MAX_EXPANDED_BYTES {
                return Err(Error::Syntax(SyntaxError::new(
                    0,
                    "expanded command is too long",
                )));
            }
            *used += text.len();
            value.push_str(text);
        }
        Ok(value)
    }

    /// Expand the words of one command and open its redirections in `standard`.
    ///
    /// The caller keeps the streams. An async function that takes them by
    /// value stores them two times (Core issue 1353).
    async fn prepare(
        &self,
        tokens: &[Token<'_>],
        standard: &mut Standard<'static>,
    ) -> Result<Vec<String>> {
        let mut arguments = Vec::new();
        let mut used = 0;
        let mut iterator = tokens.iter();
        while let Some(token) = iterator.next() {
            if let Kind::Word(raw) = token.kind {
                arguments.push(self.expand(raw, &mut used)?);
                continue;
            }
            let Some(Token {
                kind: Kind::Word(raw),
                ..
            }) = iterator.next()
            else {
                return Err(Error::MissingFileNameAfterRedirectOut);
            };
            let path = self.expand(raw, &mut used)?;
            if path.is_empty() {
                return Err(Error::InvalidPath);
            }
            let path = if Path::from_str(&path).is_absolute() {
                Path::from_str(&path).to_owned()
            } else {
                self.current_directory
                    .clone()
                    .join(Path::from_str(&path))
                    .ok_or(Error::InvalidPath)?
            };
            let flags = match token.kind {
                Kind::Input => AccessFlags::Read.into(),
                Kind::Append | Kind::ErrorAppend => Flags::new(
                    AccessFlags::Write,
                    Some(CreateFlags::Create),
                    Some(StateFlags::Append),
                ),
                _ => Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
            };
            let file = File::open(self.context.virtual_file_system, self.task, &path, flags)
                .await
                .map_err(Error::FailedToOpenFile)?;
            match token.kind {
                Kind::Input => {
                    standard.standard_in = file;
                }
                Kind::ErrorOutput | Kind::ErrorAppend => {
                    standard.standard_error = file;
                }
                _ => {
                    standard.standard_out = file;
                }
            }
        }
        Ok(arguments)
    }

    pub(crate) async fn run_arguments(&mut self, arguments: &[String]) -> usize {
        let Some(name) = arguments.first() else {
            return 0;
        };
        let search_path = self
            .context
            .task_manager
            .get_environment_variable(self.task, resolver::SEARCH_PATH_VARIABLE)
            .ok();
        let paths = search_path.as_ref().map_or("", |path| path.get_value());
        let result = match Builtin::find(name).map(|builtin| builtin.run) {
            // Other commands do not reserve space for `sudo` (applications#398).
            Some(Run::Sudo) => return Box::pin(self.sudo(arguments)).await,
            #[cfg(feature = "account-commands")]
            Some(Run::Account(command)) => Box::pin(self.account_command(command, arguments))
                .await
                .map(|()| 0),
            Some(Run::Command {
                start,
                handles_stop_request,
            }) => {
                let mut options = Options::new(Arguments(arguments[1..].iter()));
                let mut context = ShellCommandContext::new(self);
                dispatch(
                    start,
                    handles_stop_request,
                    &mut context,
                    &mut options,
                    paths,
                )
                .await
                .map(|()| 0)
            }
            None => {
                self.execute(arguments.iter().map(String::as_str), paths)
                    .await
            }
        };
        match result {
            Ok(status) => status,
            Err(Error::ExitStatus(status)) => status.get(),
            Err(error) => {
                let status = error.command_status();
                self.diagnostic(error).await;
                status
            }
        }
    }
}

#[cfg(test)]
#[path = "execution_tests.rs"]
pub(crate) mod tests;
