use crate::{
    Shell,
    error::{Error, Result},
    resolver::resolve_for_task,
};
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use core::pin::Pin;
use xila::{
    executable::{ExecutableContext, Launch, Standard, execute_with},
    file_system::Path,
    task::JoinHandle,
};

/// Launch an executable from a heap block of its own.
///
/// The launch state is about 1 KB. The caller drops it before it waits for
/// the program, which can run for a long time. This function is not inlined,
/// because the poll function of the caller would otherwise keep stack space
/// for the state.
#[inline(never)]
pub(crate) fn start_executable(
    context: &'static ExecutableContext,
    path: &Path,
    arguments: Vec<String>,
    standard: Standard<'static>,
    launch: Launch,
) -> Pin<Box<impl Future<Output = xila::executable::Result<JoinHandle<isize>>>>> {
    Box::pin(execute_with(
        context, path, arguments, standard, None, launch,
    ))
}

/// Wait for the start and the end of a program, and return its status.
pub(crate) async fn wait_for_end(
    start: Pin<Box<impl Future<Output = xila::executable::Result<JoinHandle<isize>>>>>,
) -> Result<usize> {
    let status = start
        .await
        .map_err(|error| match error {
            xila::executable::Error::PermissionDenied
            | xila::executable::Error::FileSystem(xila::io_error::Kind::PermissionDenied) => {
                Error::PermissionDenied
            }
            error => Error::CommandFailedToStart(error),
        })?
        .join()
        .await;

    Ok(status.unsigned_abs().min(255))
}

impl Shell {
    pub async fn execute<'a, I>(&mut self, input: I, paths: &str) -> Result<usize>
    where
        I: IntoIterator<Item = &'a str>,
    {
        // - Set the current directory for the following commands.
        self.context
            .task_manager
            .set_environment_variable(
                self.task,
                "Current_directory",
                self.current_directory.as_str(),
            )
            .map_err(Error::FailedToSetCurrentDirectory)?;

        let mut arguments = input.into_iter();

        let name = arguments.next().ok_or(Error::MissingCommand)?;
        let path = resolve_for_task(
            self.context,
            self.task,
            &self.current_directory,
            name,
            paths,
        )
        .await?;

        self.run(&path, arguments).await
    }

    async fn run<'a, I>(&mut self, path: &Path, arguments: I) -> Result<usize>
    where
        I: Iterator<Item = &'a str>,
    {
        let standard = self
            .standard
            .duplicate()
            .await
            .map_err(Error::FailedToOpenFile)?;

        let arguments: Vec<String> = arguments.into_iter().map(|s| s.to_string()).collect();

        let launch = Launch::default();
        #[cfg(feature = "terminal-interrupt")]
        let launch = launch.with_parent_interrupts();
        wait_for_end(start_executable(
            self.context,
            path,
            arguments,
            standard,
            launch,
        ))
        .await
    }
}
