use xila::{
    file_system::{AccessFlags, Path},
    virtual_file_system::File,
};

use crate::{Error, Result, commands::check_no_more_options};

use super::{CommandContext, Options, paths::join_path};

/// Copy the rest of `file` to the output of the command.
pub(super) async fn copy_file(
    context: &mut CommandContext<'_>,
    file: &mut File<'_>,
    buffer: &mut [u8],
) -> Result<()> {
    loop {
        let count = file.read(buffer).await.map_err(Error::FailedToReadFile)?;
        if count == 0 {
            return Ok(());
        }
        context.write_out(&buffer[..count]).await?;
    }
}

async fn read_file_and_write(context: &mut CommandContext<'_>, path: &Path) -> Result<()> {
    let virtual_file_system = &context.executable_context().virtual_file_system;

    let mut file = File::open(
        virtual_file_system,
        context.task_id(),
        path,
        AccessFlags::Read.into(),
    )
    .await
    .map_err(Error::FailedToOpenFile)?;

    copy_file(context, &mut file, &mut [0; 256]).await
}

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
) -> Result<(), Error<'a>> {
    check_no_more_options(options)?;

    let mut supplied = false;
    while let Some(argument) = options.next_positional() {
        supplied = true;
        if argument == "-" {
            copy_input(context).await?;
        } else {
            let path = join_path(context.current_directory(), argument);
            read_file_and_write(context, &path).await?;
        }
    }
    if !supplied {
        copy_input(context).await?;
    }

    Ok(())
}

async fn copy_input(context: &mut CommandContext<'_>) -> Result<()> {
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
