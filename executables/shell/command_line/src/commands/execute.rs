use crate::{
    Shell,
    error::{Error, Result},
    resolver::resolve_for_task,
};
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use xila::file_system::Path;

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

        #[cfg(not(feature = "terminal-interrupt"))]
        let command =
            xila::executable::execute(self.context, path, arguments, standard, None).await;
        #[cfg(feature = "terminal-interrupt")]
        let command = xila::executable::execute_with(
            self.context,
            path,
            arguments,
            standard,
            None,
            xila::executable::Launch::default().with_parent_interrupts(),
        )
        .await;
        let status = command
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
}
