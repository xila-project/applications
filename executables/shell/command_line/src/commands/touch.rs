use crate::{Error, Result};
use getargs_derive::Error as ArgumentError;
use xila::{
    file_system::{AccessFlags, CreateFlags, Flags},
    virtual_file_system::File,
};

use super::{CommandContext, Options, paths::resolve_path};

pub(super) const HELP: &str =
    "Usage: touch FILE...\nCreate missing files and update access and modification times.";

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
) -> Result<(), crate::Error<'a>> {
    match options.next_opt() {
        Ok(None) => {}
        Ok(Some(getargs::Opt::Long("help"))) | Ok(Some(getargs::Opt::Short('h'))) => {
            return Err(Error::ArgumentParsing(ArgumentError::Help(HELP)));
        }
        _ => return Err(Error::InvalidOption),
    }

    let mut supplied_path = false;
    while let Some(argument) = options.next_positional() {
        supplied_path = true;
        let path = resolve_path(context.current_directory(), argument)?;
        let virtual_file_system = context.executable_context().virtual_file_system;
        let file = File::open(
            virtual_file_system,
            context.task_id(),
            &path,
            Flags::new(AccessFlags::Write, Some(CreateFlags::Create), None),
        )
        .await
        .map_err(Error::FailedToOpenFile)?;
        file.close(virtual_file_system)
            .await
            .map_err(Error::FailedToOpenFile)?;
    }

    if !supplied_path {
        return Err(Error::InvalidNumberOfArguments);
    }

    Ok(())
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod filesystem_tests {
    use super::*;
    use crate::{
        Shell,
        execution::tests::{run, shell},
    };
    use alloc::borrow::ToOwned;
    use xila::task;
    use xila::{
        file_system::{Path, Statistics},
        virtual_file_system::Directory,
    };

    async fn statistics(shell: &Shell, path: &str) -> Statistics {
        shell
            .context
            .virtual_file_system
            .get_statistics(&path)
            .await
            .unwrap()
    }

    #[task::test]
    async fn creates_missing_files_touches_existing_files_and_resolves_relative_paths() {
        let mut shell = shell().await;
        let (task, vfs) = (shell.task, shell.context.virtual_file_system);
        Directory::create(vfs, task, "/touch_test").await.unwrap();
        shell.current_directory = Path::from_str("/touch_test").to_owned();

        run(&mut shell, "touch new also-new").await.unwrap();
        let created = statistics(&shell, "/touch_test/new").await;
        assert_eq!(created.size, 0);
        assert_eq!(created.kind, xila::file_system::Kind::File);
        assert_eq!(statistics(&shell, "/touch_test/also-new").await.size, 0);

        let mut existing = File::open(
            vfs,
            task,
            "/touch_test/new",
            Flags::new(AccessFlags::Write, None, None),
        )
        .await
        .unwrap();
        existing.write(b"preserve contents").await.unwrap();
        existing.close(vfs).await.unwrap();
        let before = statistics(&shell, "/touch_test/new").await;

        run(&mut shell, "touch new").await.unwrap();
        let after = statistics(&shell, "/touch_test/new").await;
        assert_eq!(after.size, before.size);
        assert!(after.modification >= before.modification);
    }

    #[task::test]
    async fn rejects_missing_arguments_invalid_paths_and_directories() {
        let mut shell = shell().await;
        let (task, vfs) = (shell.task, shell.context.virtual_file_system);
        Directory::create(vfs, task, "/touch_test").await.unwrap();
        Directory::create(vfs, task, "/touch_test/directory")
            .await
            .unwrap();
        shell.current_directory = Path::from_str("/touch_test").to_owned();

        assert!(matches!(
            run(&mut shell, "touch").await,
            Err(Error::InvalidNumberOfArguments)
        ));
        assert!(run(&mut shell, "touch -R file").await.is_err());
        assert!(matches!(
            run(&mut shell, "touch bad\0path").await,
            Err(Error::InvalidPath)
        ));
        assert!(matches!(
            run(&mut shell, "touch directory").await,
            Err(Error::FailedToOpenFile(_))
        ));
    }
}
