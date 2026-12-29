use getargs::Options;
use getargs_derive::GetArgs;

use crate::Result;

use super::CommandContext;

#[derive(GetArgs)]
#[command(name = "exit", about = "Exit the shell.")]
pub(super) struct ExitArguments {}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let _ = ExitArguments::parse(options)?;

    context.stop();

    Ok(())
}
