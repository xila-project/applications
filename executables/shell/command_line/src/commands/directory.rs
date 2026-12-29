use crate::{Error, Result};
use getargs::Options;
use getargs_derive::GetArgs;
use xila::{file_system::Kind, virtual_file_system::Directory};

use super::{CommandContext, paths::resolve_path};

#[derive(GetArgs)]
#[command(name = "mkdir", about = "Create a directory.")]
pub(super) struct DirectoryCreateArguments<'a> {
    path: &'a str,
}

#[derive(GetArgs)]
#[command(name = "rmdir", about = "Remove a directory.")]
pub(super) struct DirectoryRemoveArguments<'a> {
    path: &'a str,
}

#[derive(GetArgs)]
#[command(name = "rm", about = "Remove a file.")]
pub(super) struct FileRemoveArguments<'a> {
    path: &'a str,
}

fn can_remove_with_rm(kind: Kind) -> bool {
    kind != Kind::Directory
}

fn can_remove_with_rmdir(kind: Kind) -> bool {
    kind == Kind::Directory
}

pub(super) async fn create<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let DirectoryCreateArguments { path } = DirectoryCreateArguments::parse(options)?;

    let path = resolve_path(context.current_directory(), path)?;

    Directory::create(
        context.executable_context().virtual_file_system,
        context.task_id(),
        &path,
    )
    .await
    .map_err(Error::FailedToCreateDirectory)
}

pub(super) async fn remove_file<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let FileRemoveArguments { path } = FileRemoveArguments::parse(options)?;
    let path = resolve_path(context.current_directory(), path)?;

    let statistics = context
        .executable_context()
        .virtual_file_system
        .get_statistics(&path)
        .await
        .map_err(Error::FailedToGetMetadata)?;

    if !can_remove_with_rm(statistics.kind) {
        return Err(Error::InvalidArgument);
    }

    context
        .executable_context()
        .virtual_file_system
        .remove(context.task_id(), &path)
        .await
        .map_err(Error::FailedToRemoveDirectory)
}

pub(super) async fn remove<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let DirectoryRemoveArguments { path } = DirectoryRemoveArguments::parse(options)?;
    let path = resolve_path(context.current_directory(), path)?;

    let statistics = context
        .executable_context()
        .virtual_file_system
        .get_statistics(&path)
        .await
        .map_err(Error::FailedToGetMetadata)?;

    if !can_remove_with_rmdir(statistics.kind) {
        return Err(Error::InvalidArgument);
    }

    context
        .executable_context()
        .virtual_file_system
        .remove(context.task_id(), &path)
        .await
        .map_err(Error::FailedToRemoveDirectory)
}

#[cfg(test)]
mod tests {
    use super::{can_remove_with_rm, can_remove_with_rmdir};
    use xila::file_system::Kind;

    #[test]
    fn rm_rejects_directories() {
        assert!(!can_remove_with_rm(Kind::Directory));
    }

    #[test]
    fn rm_accepts_files() {
        assert!(can_remove_with_rm(Kind::File));
    }

    #[test]
    fn rmdir_accepts_directories_only() {
        assert!(can_remove_with_rmdir(Kind::Directory));
        assert!(!can_remove_with_rmdir(Kind::File));
    }
}
