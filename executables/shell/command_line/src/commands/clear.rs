use crate::Result;
use getargs::Options;
use getargs_derive::GetArgs;

use super::CommandContext;

#[derive(GetArgs)]
#[command(name = "clear", about = "Clear the terminal.")]
pub(super) struct ClearArguments {}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let _ = ClearArguments::parse(options)?;

    context.write_out_fmt(format_args!("\x1B[2J")).await?;
    context.write_out_fmt(format_args!("\x1B[H")).await?;

    Ok(())
}
