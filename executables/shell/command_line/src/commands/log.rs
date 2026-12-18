//! `log`: print the recent log lines of the `/devices/log` device node, and set
//! the log levels through its control commands. [`device::log`] describes the
//! node. Only `root` may write to it, so only `root` sets a level or removes the
//! lines.

use core::time::Duration;

use device::log::{CLEAR, GET_LEVELS, LOG_PATH, SET_CONSOLE_LEVEL, SET_RING_LEVEL};
use embassy_futures::select::{Either, select};
use getargs_derive::GetArgs;
use xila::file_system::{AccessFlags, Path};
use xila::log::{Level, LevelFilter};
use xila::virtual_file_system::File;

use super::{CommandContext, UserCommand};
use crate::{Error, Result};

/// The time between two reads of the node with `--follow`.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

pub struct LogCommand;

#[derive(GetArgs)]
#[command(name = "log", about = "Print the recent log lines.")]
pub(super) struct LogArguments {
    /// Continue to print new lines until you press Enter.
    #[arg(short = 'f', long = "follow")]
    follow: bool,
    /// Print only this level and more severe ones: error, warning, information, debug or trace.
    #[arg(short = 'l', long = "level")]
    level: Option<Level>,
    /// Print the console level and the ring level.
    #[arg(long = "levels")]
    levels: bool,
    /// Set the console level, as root: off, error, warning, information, debug or trace.
    #[arg(long = "console-level")]
    console_level: Option<LevelFilter>,
    /// Set the ring level, as root. It takes the same values.
    #[arg(long = "ring-level")]
    ring_level: Option<LevelFilter>,
    /// Remove the kept lines, as root.
    #[arg(long = "clear")]
    clear: bool,
}

impl UserCommand for LogCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        _paths: &str,
    ) -> Result<(), Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext,
    {
        let arguments = LogArguments::parse(options)?;
        let prints = arguments.follow || arguments.level.is_some();
        let changes =
            arguments.console_level.is_some() || arguments.ring_level.is_some() || arguments.clear;

        if (changes || arguments.levels) && prints {
            return Err(Error::InvalidOption);
        }

        // The node lets only its owner open it for writing.
        let access = if changes {
            AccessFlags::READ_WRITE
        } else {
            AccessFlags::Read
        };
        let mut file = open(context, access).await?;
        if changes {
            if let Some(level) = arguments.console_level {
                file.control(SET_CONSOLE_LEVEL, &(level as u8))
                    .await
                    .map_err(Error::FailedToControlDevice)?;
            }
            if let Some(level) = arguments.ring_level {
                file.control(SET_RING_LEVEL, &(level as u8))
                    .await
                    .map_err(Error::FailedToControlDevice)?;
            }
            if arguments.clear {
                file.control(CLEAR, &())
                    .await
                    .map_err(Error::FailedToControlDevice)?;
            }
        }

        if arguments.levels {
            let levels = file
                .control(GET_LEVELS, &())
                .await
                .map_err(Error::FailedToControlDevice)?;
            let name = |level: u8| {
                LevelFilter::ALL
                    .get(usize::from(level))
                    .map_or("?", |level| level.as_str())
            };
            context
                .write_out_fmt(format_args!(
                    "console: {}\nring: {}\n",
                    name(levels.console),
                    name(levels.ring)
                ))
                .await?;
        }

        if changes || arguments.levels {
            return Ok(());
        }

        print_lines(context, &mut file, arguments.level).await?;
        if arguments.follow {
            follow(context, &mut file, arguments.level).await?;
        }
        Ok(())
    }
}

async fn open<C: CommandContext>(context: &C, access: AccessFlags) -> Result<File<'static>> {
    let executable_context = context.executable_context();
    let task = executable_context
        .task_manager
        .get_current_task_identifier()
        .await;
    File::open(
        executable_context.virtual_file_system,
        task,
        Path::from_str(LOG_PATH),
        access.into(),
    )
    .await
    .map_err(Error::FailedToOpenFile)
}

/// Prints the lines that the file did not give yet.
async fn print_lines<C: CommandContext>(
    context: &mut C,
    file: &mut File<'static>,
    maximum: Option<Level>,
) -> Result<()> {
    // One read gives whole lines, and a line is shorter than this buffer.
    let mut buffer = [0; 256];
    loop {
        // Printing can itself add lines, so this loop must be able to stop.
        if termination_requested(context).await {
            return Ok(());
        }
        let count = file
            .read(&mut buffer)
            .await
            .map_err(Error::FailedToReadFile)?;
        if count == 0 {
            return Ok(());
        }
        for line in buffer[..count].split_inclusive(|&byte| byte == b'\n') {
            if is_shown(line, maximum) {
                context.write_out(line).await?;
            }
        }
    }
}

/// Returns whether `--level` keeps the line `[time] level target: message`.
/// A line of another form, such as the count of lost messages, is kept.
fn is_shown(line: &[u8], maximum: Option<Level>) -> bool {
    let level = line
        .split(|&byte| byte == b' ')
        .nth(1)
        .and_then(|name| core::str::from_utf8(name).ok())
        .and_then(|name| name.parse::<Level>().ok());
    match (level, maximum) {
        (Some(level), Some(maximum)) => level <= maximum,
        _ => true,
    }
}

async fn termination_requested<C: CommandContext>(context: &C) -> bool {
    let manager = context.executable_context().task_manager;
    xila::lifecycle::tasks::termination_requested(manager, context.task_id()).await
}

/// Prints new lines until a line of standard input arrives or the task must
/// stop. At the end of standard input, only the second condition remains.
async fn follow<C: CommandContext>(
    context: &mut C,
    file: &mut File<'static>,
    maximum: Option<Level>,
) -> Result<()> {
    // Takes the line that stops the command, so the Shell does not run it. One
    // byte at a time leaves the lines after it in the input.
    let mut input = [0; 1];
    let mut watch_input = true;
    while !termination_requested(context).await {
        if watch_input {
            match select(
                context.standard().input().read(&mut input),
                xila::task::Manager::sleep(POLL_INTERVAL),
            )
            .await
            {
                Either::First(Ok(0)) => watch_input = false,
                Either::First(result) => {
                    result.map_err(Error::FailedToReadFile)?;
                    if matches!(input, [b'\n' | b'\r']) {
                        return Ok(());
                    }
                }
                Either::Second(()) => {}
            }
        } else {
            xila::task::Manager::sleep(POLL_INTERVAL).await;
        }
        print_lines(context, file, maximum).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_option_keeps_more_severe_lines() {
        let line = b"[12.345] warning network: no address\n";
        assert!(is_shown(line, None));
        assert!(is_shown(line, Some(Level::Warning)));
        assert!(is_shown(line, Some(Level::Trace)));
        assert!(!is_shown(line, Some(Level::Error)));
    }

    #[test]
    fn level_option_keeps_other_lines() {
        assert!(is_shown(b"(3 log messages lost)\n", Some(Level::Error)));
        assert!(is_shown(b"\n", Some(Level::Error)));
    }

    #[test]
    fn arguments_accept_level_names() {
        let arguments = LogArguments::from_args(
            ["-f", "--level", "warning", "--console-level", "off"].into_iter(),
        )
        .unwrap();
        assert!(arguments.follow);
        assert_eq!(arguments.level, Some(Level::Warning));
        assert_eq!(arguments.console_level, Some(LevelFilter::Off));
        assert!(LogArguments::from_args(["--level", "loud"].into_iter()).is_err());
    }
}
