use crate::{Error, Result};
use getargs::Options;
use getargs_derive::GetArgs;

use super::CommandContext;

#[derive(GetArgs)]
#[command(
    name = "export",
    about = "Set an environment variable using NAME=VALUE."
)]
pub(super) struct SetEnvironmentVariableArguments<'a> {
    argument: &'a str,
}

#[derive(GetArgs)]
#[command(name = "unset", about = "Remove an environment variable.")]
pub(super) struct RemoveEnvironmentVariableArguments<'a> {
    name: &'a str,
}

#[derive(GetArgs)]
#[command(name = "printenv", about = "Print one or all environment variables.")]
pub(super) struct GetEnvironmentVariableArguments<'a> {
    #[arg(default_value = "")]
    key: &'a str,
}

pub(super) async fn set<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let SetEnvironmentVariableArguments { argument } =
        SetEnvironmentVariableArguments::parse(options)?;

    let (name, value) = argument.split_once('=').ok_or(Error::InvalidArgument)?;

    context
        .executable_context()
        .task_manager
        .set_environment_variable(context.task_id(), name, value)
        .map_err(Error::FailedToSetEnvironmentVariable)
}

pub(super) async fn remove<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let RemoveEnvironmentVariableArguments { name } =
        RemoveEnvironmentVariableArguments::parse(options)?;

    context
        .executable_context()
        .task_manager
        .remove_environment_variable(context.task_id(), name)
        .map_err(Error::FailedToRemoveEnvironmentVariable)
}

pub(super) async fn print<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let GetEnvironmentVariableArguments { key } = GetEnvironmentVariableArguments::parse(options)?;
    let task_manager = &context.executable_context().task_manager;

    if key.is_empty() {
        let environment_variables = task_manager
            .get_environment_variables(context.task_id())
            .map_err(|_| crate::Error::FailedToGetTaskIdentifier)?;

        for environment_variable in environment_variables {
            context
                .write_out_fmt(format_args!(
                    "{}={}\n",
                    environment_variable.get_name(),
                    environment_variable.get_value()
                ))
                .await?;
        }
    } else {
        let environment_variable = task_manager
            .get_environment_variable(context.task_id(), key)
            .map_err(|_| crate::Error::FailedToGetTaskIdentifier)?;

        context
            .write_out_fmt(format_args!(
                "{}={}\n",
                environment_variable.get_name(),
                environment_variable.get_value()
            ))
            .await?;
    }

    Ok(())
}
