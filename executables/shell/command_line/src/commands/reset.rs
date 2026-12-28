use device::power::{Capabilities, GET_CAPABILITIES};
use getargs_derive::GetArgs;
use xila::{
    authentication,
    file_system::{AccessFlags, character_device::GET_TERMINAL_ATTRIBUTES},
    internationalization::t,
    lifecycle::{self, Action},
    users::UserIdentifier,
    virtual_file_system::File,
};

use super::{CommandContext, STOPPED_STATUS};
use crate::{Error, Result};

#[derive(GetArgs)]
#[command(name = "reset")]
pub(super) struct ResetArguments {
    #[arg(long = "factory")]
    factory: bool,
}

pub(super) async fn write_help(context: &mut impl CommandContext) -> Result<()> {
    context
        .write_out_line(t!("factory_reset.usage").as_bytes())
        .await?;
    context
        .write_out_line(t!("factory_reset.warning").as_bytes())
        .await
}

pub(super) async fn execute<'a, I: Iterator<Item = &'a str>>(
    context: &mut impl CommandContext,
    options: &mut getargs::Options<&'a str, I>,
) -> Result<(), Error<'a>> {
    match ResetArguments::parse(options) {
        Ok(arguments) if arguments.factory => {}
        Err(getargs_derive::Error::Help(_)) => return write_help(context).await,
        Ok(_) => return Err(Error::FactoryResetUsage),
        Err(error) => return Err(error.into()),
    }

    let executable = context.executable_context();
    let task = context.task_id();
    let user = executable
        .task_manager
        .get_user(task)
        .map_err(Error::FailedToGetTaskUser)?;
    if user != UserIdentifier::ROOT {
        return Err(Error::NotRoot);
    }

    context
        .standard()
        .input()
        .control(GET_TERMINAL_ATTRIBUTES, &())
        .await
        .map_err(|_| Error::FactoryResetTerminalRequired)?;

    context
        .write_out_line(t!("factory_reset.warning").as_bytes())
        .await?;
    context
        .write_out(t!("factory_reset.confirm").as_bytes())
        .await?;
    let standard = context.standard();
    standard
        .out()
        .flush()
        .await
        .map_err(Error::FailedToWriteFile)?;
    if !confirm(standard, task).await? {
        context.write_out(b"\n").await?;
        context
            .write_out_line(t!("factory_reset.cancelled").as_bytes())
            .await?;
        if context.stop_request().requested() {
            return Err(Error::ExitStatus(STOPPED_STATUS));
        }
        return Ok(());
    }

    let file_system = executable.virtual_file_system;
    if !lifecycle::SYSTEM.is_running() {
        return Err(Error::FactoryResetRestartUnavailable);
    }
    let mut power = File::open(
        file_system,
        task,
        lifecycle::POWER_DEVICE_PATH,
        AccessFlags::Write.into(),
    )
    .await
    .map_err(|_| Error::FactoryResetRestartUnavailable)?;
    let capabilities = power.control(GET_CAPABILITIES, &()).await;
    power
        .close(file_system)
        .await
        .map_err(|_| Error::FactoryResetRestartUnavailable)?;
    if !capabilities.is_ok_and(|flags| Capabilities(flags).contains(Capabilities::RESTART)) {
        return Err(Error::FactoryResetRestartUnavailable);
    }
    authentication::recovery::factory_reset(&authentication::Context {
        virtual_file_system: file_system,
        task_manager: executable.task_manager,
        users_manager: executable.users_manager,
        task,
    })
    .await
    .map_err(Error::FactoryReset)?;

    // The users manager keeps the old records until restart.
    context.stop();
    lifecycle::request(file_system, task, Action::Restart, 0)
        .await
        .map_err(Error::FactoryResetRestartFailed)
}

/// Match a full LF or CRLF line. Read a wrong answer to its end without
/// allocating or leaving bytes for the shell to interpret as another command.
async fn confirm(
    standard: &mut xila::executable::Standard<'_>,
    task: xila::task::TaskIdentifier,
) -> Result<bool> {
    let mut remaining = Some(b"yes\r".as_slice());
    let mut byte = [0];
    while let Some(1) = crate::read_input_byte(standard, task, &mut byte)
        .await
        .map_err(Error::FailedToReadFile)?
    {
        if byte[0] == b'\n' {
            return Ok(matches!(remaining, Some(b"\r" | b"")));
        }
        remaining = remaining.and_then(|expected| expected.strip_prefix(&byte));
    }
    Ok(false)
}
