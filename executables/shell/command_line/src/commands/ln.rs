use crate::{Error, Result};
use alloc::vec;
use getargs_derive::{Error as ArgumentError, GetArgs};
use xila::file_system::Path;

use super::{CommandContext, paths::resolve_path};

pub(super) const LINK_HELP: &str = "Usage: ln TARGET LINK\nCreate a symbolic link.";
pub(super) const READ_LINK_HELP: &str = "Usage: readlink LINK\nPrint a symbolic link target.";

#[derive(GetArgs)]
#[command(name = "ln", about = "Create a symbolic link.")]
struct LinkArguments<'a> {
    target: &'a str,
    link: &'a str,
}

pub(super) async fn link<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    match options.next_opt() {
        Ok(None) => {}
        Ok(Some(getargs::Opt::Long("help"))) | Ok(Some(getargs::Opt::Short('h'))) => {
            return Err(Error::ArgumentParsing(ArgumentError::Help(LINK_HELP)));
        }
        _ => return Err(Error::InvalidOption),
    }
    let LinkArguments { target, link } = LinkArguments::parse(options)?;
    let link = resolve_path(context.current_directory(), link)?;
    context
        .executable_context()
        .virtual_file_system
        .create_symlink(context.task_id(), Path::from_str(target), &link)
        .await
        .map_err(Error::FailedToCreateSymbolicLink)
}

pub(super) async fn read_link<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    match options.next_opt() {
        Ok(None) => {}
        Ok(Some(getargs::Opt::Long("help"))) | Ok(Some(getargs::Opt::Short('h'))) => {
            return Err(Error::ArgumentParsing(ArgumentError::Help(READ_LINK_HELP)));
        }
        _ => return Err(Error::InvalidOption),
    };
    let Some(path) = options.next_positional() else {
        return Err(Error::InvalidNumberOfArguments);
    };
    if options.next_positional().is_some() {
        return Err(Error::InvalidNumberOfArguments);
    }
    let path = resolve_path(context.current_directory(), path)?;
    let mut target = vec![0; 4096];
    let length = context
        .executable_context()
        .virtual_file_system
        .read_symlink(context.task_id(), &path, &mut target)
        .await
        .map_err(Error::FailedToReadSymbolicLink)?;
    context.write_out_line(&target[..length]).await
}

#[cfg(test)]
mod tests {
    use super::LinkArguments;

    #[test]
    fn link_requires_target_and_link_paths() {
        assert!(LinkArguments::parse(&mut getargs::Options::new(["target"].into_iter())).is_err());
        assert!(
            LinkArguments::parse(&mut getargs::Options::new(
                ["target", "link", "extra"].into_iter()
            ))
            .is_err()
        );
    }
}
