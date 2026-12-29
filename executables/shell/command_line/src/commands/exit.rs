use getargs_derive::GetArgs;

use crate::Result;

use super::{CommandContext, Options};

#[derive(GetArgs)]
#[command(name = "exit", about = "Exit the shell.")]
pub(super) struct ExitArguments {}

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
) -> Result<(), crate::Error<'a>> {
    let _ = ExitArguments::parse(options)?;

    context.stop();

    Ok(())
}
