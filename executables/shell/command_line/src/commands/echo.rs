use super::CommandContext;
use crate::Result;
use getargs::Options;
pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    arguments: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let mut first = true;
    while let Some(argument) = arguments.next_positional() {
        if !first {
            context.write_out(b" ").await?;
        }
        context.write_out(argument.as_bytes()).await?;
        first = false;
    }
    context.write_out(b"\n").await
}
