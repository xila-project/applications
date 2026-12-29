use crate::{Error, Result};
use getargs::Arg;

use super::{CommandContext, paths::resolve_path};

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let mut had_operand = false;
    while let Some(argument) = options.next_arg().map_err(|_| Error::InvalidOption)? {
        match argument {
            Arg::Long("help") | Arg::Short('h') => {
                context
                    .write_out_fmt(format_args!("{}\n", RealpathArguments::HELP))
                    .await?;
                return Ok(());
            }
            Arg::Positional(path) => {
                let path = resolve_path(context.current_directory(), path)?.canonicalize();
                context
                    .executable_context()
                    .virtual_file_system
                    .get_statistics(&path)
                    .await
                    .map_err(Error::FailedToGetMetadata)?;
                context
                    .write_out_fmt(format_args!("{}\n", path.as_str()))
                    .await?;
                had_operand = true;
            }
            _ => return Err(Error::InvalidOption),
        }
    }

    if !had_operand {
        return Err(Error::MissingPositionalArgument("path"));
    }

    Ok(())
}

pub(super) struct RealpathArguments;

impl RealpathArguments {
    pub const HELP: &'static str =
        "Usage: realpath PATH...\nPrint canonical paths for existing files and directories.";
}
