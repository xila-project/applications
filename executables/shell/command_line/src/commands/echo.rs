use super::{CommandContext, Options};
use crate::Result;
pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    arguments: &mut Options<'a>,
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
