use crate::{Error, Result};
use getargs_derive::GetArgs;
use xila::{file_system::Path, virtual_file_system::Directory};

use super::{CommandContext, Options, paths::join_canonical_path};

#[derive(GetArgs)]
#[command(name = "cd", about = "Change the current directory.")]
pub(super) struct ChangeDirectoryArguments<'a> {
    path: &'a str,
}

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
) -> Result<(), crate::Error<'a>> {
    let ChangeDirectoryArguments { path } = ChangeDirectoryArguments::parse(options)?;

    let current_directory = join_canonical_path(context.current_directory(), path);

    ensure_directory_exists(context, &current_directory).await?;

    context.set_current_directory(current_directory);

    Ok(())
}

async fn ensure_directory_exists(context: &CommandContext<'_>, directory: &Path) -> Result<()> {
    let virtual_file_system = &context.executable_context().virtual_file_system;

    let _ = Directory::open(virtual_file_system, context.task_id(), directory)
        .await
        .map_err(Error::FailedToOpenDirectory)?
        .close(virtual_file_system)
        .await;

    Ok(())
}
