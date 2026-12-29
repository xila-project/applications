use crate::{Error, Result};
use getargs_derive::GetArgs;

use super::{CommandContext, paths::resolve_path};

#[derive(GetArgs)]
#[command(
    name = "mv",
    about = "Rename a file or directory to the destination path. Both paths must be on the same mounted filesystem."
)]
pub(super) struct MoveArguments<'a> {
    source: &'a str,
    destination: &'a str,
}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), crate::Error<'a>> {
    let MoveArguments {
        source,
        destination,
    } = MoveArguments::parse(options)?;
    let source = resolve_path(context.current_directory(), source)?;
    let destination = resolve_path(context.current_directory(), destination)?;

    context
        .executable_context()
        .virtual_file_system
        .rename(context.task_id(), &source, &destination)
        .await
        .map_err(Error::FailedToRename)
}

#[cfg(test)]
mod tests {
    use super::MoveArguments;

    #[test]
    fn move_requires_exactly_two_paths_and_rejects_options() {
        for args in [
            alloc::vec![],
            alloc::vec!["source"],
            alloc::vec!["source", "destination", "extra"],
            alloc::vec!["-f", "source"],
        ] {
            assert!(MoveArguments::parse(&mut getargs::Options::new(args.into_iter())).is_err());
        }
    }
}
