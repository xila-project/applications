use getargs::Options;
use getargs_derive::GetArgs;
use xila::internationalization::t;

use crate::{Result, resolver::resolve_for_task};

use super::{CommandContext, resolve_user_command};

#[derive(GetArgs)]
#[command(name = "which", about = "Find an executable.")]
pub(super) struct WhichArguments<'a> {
    command: &'a str,
}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
    paths: &str,
) -> Result<(), crate::Error<'a>> {
    let WhichArguments { command } = WhichArguments::parse(options)?;

    // Built-ins take precedence in execution; `which` reports them as built-ins
    // instead of searching the search path.
    if resolve_user_command(command).is_some() {
        context
            .write_out_fmt(format_args!("{}\n", t!("which.built_in", arg0 = command)))
            .await?;
        return Ok(());
    }

    let path = resolve_for_task(
        context.executable_context(),
        context.task_id(),
        context.current_directory(),
        command,
        paths,
    )
    .await?;
    context
        .write_out_fmt(format_args!("{}\n", path.as_str()))
        .await?;

    Ok(())
}
