use getargs_derive::GetArgs;
use xila::internationalization::t;
use xila::virtual_file_system::Directory;

use super::{BUILTINS, CommandContext, UserCommand};
use crate::{
    Error, Result,
    resolver::{check_executable, resolve_for_task, split_search_path},
};

pub struct HelpCommand;

#[derive(GetArgs)]
#[command(name = "help", about = "List commands or show help for a command.")]
pub(super) struct HelpArguments<'a> {
    #[arg(default_value = "")]
    command: &'a str,
}

impl UserCommand for HelpCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        paths: &str,
    ) -> Result<(), Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext,
    {
        let HelpArguments { command } = HelpArguments::parse(options)?;
        #[cfg(feature = "factory-reset")]
        if command == "reset" {
            return super::reset::write_help(context).await;
        }
        if let Some((_, _, help)) = BUILTINS.iter().find(|entry| entry.0 == command) {
            return context.write_out_fmt(format_args!("{help}\n")).await;
        }

        if !command.is_empty() {
            resolve_for_task(
                context.executable_context(),
                context.task_id(),
                context.current_directory(),
                command,
                paths,
            )
            .await?;
            return context
                .write_out_fmt(format_args!(
                    "{}: {}\n",
                    command,
                    t!("help.external_executable_description")
                ))
                .await;
        }

        context
            .write_out_fmt(format_args!("{}\n", t!("help.built_in_commands_title")))
            .await?;
        for (name, _, _) in BUILTINS {
            context.write_out_fmt(format_args!("{name}\n")).await?;
        }
        context
            .write_out_fmt(format_args!("{}\n", t!("help.available_executables_title")))
            .await?;
        list_executables(context, paths).await
    }
}

/// Stream names with one open directory and one candidate path at a time.
async fn list_executables<C: CommandContext>(context: &mut C, paths: &str) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let executable_context = context.executable_context();
    let file_system = executable_context.virtual_file_system;
    let task = context.task_id();
    let user = executable_context
        .task_manager
        .get_user(task)
        .await
        .map_err(Error::FailedToGetTaskUser)?;
    for path in split_search_path(paths) {
        let Ok(mut directory) = Directory::open(file_system, task, path).await else {
            continue;
        };
        while let Some(entry) = directory
            .read()
            .await
            .map_err(Error::FailedToReadDirectoryEntry)?
        {
            if BUILTINS.iter().any(|builtin| builtin.0 == entry.name) {
                continue;
            }
            let entry_path = entry.join_path(path).ok_or(Error::FailedToJoinPath)?;
            if check_executable(executable_context, task, user, &entry_path)
                .await
                .is_ok()
            {
                context
                    .write_out_fmt(format_args!("{}\n", entry.name))
                    .await?;
            }
        }
    }
    Ok(())
}
