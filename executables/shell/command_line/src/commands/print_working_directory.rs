use super::CommandContext;

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    _options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> crate::Result<(), crate::Error<'a>> {
    let current_directory = context.current_directory_owned();
    context
        .write_out_fmt(format_args!("{}\n", current_directory.as_str()))
        .await?;
    Ok(())
}
