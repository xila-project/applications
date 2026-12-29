use getargs::Options;
use xila::{
    file_system::{AccessFlags, Path},
    virtual_file_system::File,
};

use crate::{Error, Result, commands::check_no_more_options};

use super::{CommandContext, paths::join_path};

async fn read_file_and_write<C: CommandContext>(context: &mut C, path: &Path) -> Result<()> {
    let virtual_file_system = &context.executable_context().virtual_file_system;

    let mut file = File::open(
        virtual_file_system,
        context.task_id(),
        path,
        AccessFlags::Read.into(),
    )
    .await
    .map_err(Error::FailedToOpenFile)?;

    let mut buffer = [0; 256];
    loop {
        let count = file
            .read(&mut buffer)
            .await
            .map_err(Error::FailedToReadFile)?;
        if count == 0 {
            break;
        }
        context.write_out(&buffer[..count]).await?;
    }

    Ok(())
}

pub(super) async fn execute<'a>(
    context: &mut impl CommandContext,
    options: &mut Options<&'a str, impl Iterator<Item = &'a str>>,
) -> Result<(), Error<'a>> {
    check_no_more_options(options)?;

    let mut supplied = false;
    while let Some(argument) = options.next_positional() {
        supplied = true;
        if argument == "-" {
            copy_input(context).await?;
        } else {
            let path = join_path(context.current_directory(), argument)?;
            read_file_and_write(context, &path).await?;
        }
    }
    if !supplied {
        copy_input(context).await?;
    }

    Ok(())
}

async fn copy_input<C: CommandContext>(context: &mut C) -> Result<()> {
    let mut buffer = [0; 256];
    loop {
        let count = context
            .standard()
            .input()
            .read(&mut buffer)
            .await
            .map_err(Error::FailedToReadFile)?;
        if count == 0 {
            return Ok(());
        }
        context.write_out(&buffer[..count]).await?;
    }
}
