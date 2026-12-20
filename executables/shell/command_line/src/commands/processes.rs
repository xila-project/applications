use getargs::Options;
use getargs_derive::GetArgs;
use xila::internationalization::t;
use xila::task::{Error as TaskError, StopOutcome, TaskIdentifier};

use super::CommandContext;
use crate::{Error, Result};

#[derive(GetArgs)]
#[command(
    name = "processes",
    about = "List registered tasks by identifier, user and name. Memory is shown as - because Xila does not track it by task."
)]
pub(super) struct ListArguments {}

#[derive(GetArgs)]
#[command(
    name = "stop",
    about = "Ask a task to terminate, then send Kill after one second if it is still running. Only the owner or root can stop it. A task that never checks for signals cannot stop this way."
)]
pub(super) struct StopArguments<'a> {
    identifier: &'a str,
}

pub(super) async fn list<'a, I: Iterator<Item = &'a str>, C: CommandContext>(
    context: &mut C,
    options: &mut Options<&'a str, I>,
) -> Result<(), Error<'a>> {
    ListArguments::parse(options)?;
    let executable = context.executable_context();
    let manager = executable.task_manager;
    context.write_out(b"ID\tUSER\tMEMORY\tNAME\n").await?;

    let mut after = None;
    while let Some(task) = manager.next_task(after) {
        let identifier = task.identifier();
        after = Some(identifier);
        let Ok((owner, name)) = task.owner_and_name() else {
            continue;
        };
        match executable.users_manager.get_user_name(owner).await {
            Ok(user) => {
                context
                    .write_out_fmt(format_args!("{identifier}\t{user}\t-\t{name:?}\n"))
                    .await?;
            }
            Err(_) => {
                let user = owner.as_u16();
                context
                    .write_out_fmt(format_args!("{identifier}\t{user}\t-\t{name:?}\n"))
                    .await?;
            }
        }
    }
    Ok(())
}

pub(super) async fn stop<'a, I: Iterator<Item = &'a str>, C: CommandContext>(
    context: &mut C,
    options: &mut Options<&'a str, I>,
) -> Result<(), Error<'a>> {
    let StopArguments { identifier } = StopArguments::parse(options)?;
    let identifier = identifier
        .parse()
        .map(TaskIdentifier::new)
        .map_err(|_| Error::FailedToStopTask(TaskError::InvalidTaskIdentifier))?;
    let task = context
        .executable_context()
        .task_manager
        .authority(identifier)
        .map_err(Error::FailedToStopTask)?;
    match task.stop().await.map_err(Error::FailedToStopTask)? {
        StopOutcome::Exited => {
            context
                .write_out_fmt(format_args!(
                    "{}\n",
                    t!("processes.exited", arg0 = identifier)
                ))
                .await?
        }
        StopOutcome::KillRequested => {
            context
                .write_out_fmt(format_args!(
                    "{}\n",
                    t!("processes.kill_requested", arg0 = identifier)
                ))
                .await?;
        }
    }
    Ok(())
}
