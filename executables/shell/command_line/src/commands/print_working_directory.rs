use super::{CommandContext, Options};
use alloc::borrow::ToOwned;

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    _options: &mut Options<'a>,
) -> crate::Result<(), crate::Error<'a>> {
    let current_directory = context.current_directory().to_owned();
    context
        .write_out_fmt(format_args!("{}\n", current_directory.as_str()))
        .await?;
    Ok(())
}
