//! `gpio`: read or drive a GPIO line node under `/devices/gpio`.
//! [`device::gpio`] describes the control commands and the binary read/write
//! contract. The node returns the line to high impedance when its last
//! descriptor closes, so `gpio write` keeps the descriptor open until a stop
//! signal (Control+C or task termination) arrives. Without the
//! `terminal-interrupt` feature, a line of standard input stops it too.

use core::time::Duration;

use device::gpio::{ABI_VERSION, CONFIGURE, ConfigureAbi};
#[cfg(not(feature = "terminal-interrupt"))]
use embassy_futures::select::{Either, select};
use getargs_derive::GetArgs;
use xila::file_system::{AccessFlags, Path, PathOwned};
use xila::io_error::Kind;
use xila::virtual_file_system::File;

#[cfg(feature = "terminal-interrupt")]
use super::interrupt::unless_stopped;
use super::{CommandContext, UserCommand};
use crate::{Error, Result};

const DIRECTION_INPUT: u8 = 0;
const DIRECTION_OUTPUT: u8 = 1;
const PULL_NONE: u8 = 0;
const PULL_UP: u8 = 1;
const PULL_DOWN: u8 = 2;

pub struct GpioCommand;

#[derive(GetArgs)]
#[command(
    name = "gpio",
    about = "Read or drive a GPIO line under /devices/gpio. ACTION is read (with optional --pull up|down) or write (with LEVEL 0 or 1, held until Control+C or, without terminal-interrupt, until a line of input)."
)]
pub(super) struct GpioArguments<'a> {
    /// Action: `read` or `write`.
    action: &'a str,
    /// Name of the line node in `/devices/gpio`, for example `pin4`.
    line: &'a str,
    /// Output level for `write`: `0` or `1`.
    level: Option<&'a str>,
    /// Internal pull resistor for `read`: `up` or `down`.
    #[arg(long = "pull")]
    pull: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Read { pull: u8 },
    Write { level: u8 },
}

fn parse_action<'a>(arguments: &GpioArguments<'a>) -> Result<Action, Error<'a>> {
    match arguments.action {
        "read" => {
            if arguments.level.is_some() {
                return Err(Error::InvalidArgument);
            }
            let pull = match arguments.pull {
                None => PULL_NONE,
                Some("up") => PULL_UP,
                Some("down") => PULL_DOWN,
                Some(_) => return Err(Error::InvalidArgument),
            };
            Ok(Action::Read { pull })
        }
        "write" => {
            if arguments.pull.is_some() {
                return Err(Error::InvalidOption);
            }
            let level = match arguments.level {
                Some("0") => 0,
                Some("1") => 1,
                Some(_) => return Err(Error::InvalidArgument),
                None => return Err(Error::MissingPositionalArgument("level")),
            };
            Ok(Action::Write { level })
        }
        _ => Err(Error::InvalidSubcommand("gpio")),
    }
}

fn line_path(line: &str) -> Result<PathOwned> {
    if line.is_empty() || line == "." || line == ".." || line.contains('/') {
        return Err(Error::InvalidPath);
    }
    Path::GPIO_DEVICES.join(line).ok_or(Error::InvalidPath)
}

impl UserCommand for GpioCommand {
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
        let arguments = GpioArguments::parse(options)?;
        let action = parse_action(&arguments)?;
        let path = line_path(arguments.line)?;

        let executable_context = context.executable_context();
        let vfs = executable_context.virtual_file_system;
        let task = context.task_id();
        // `CONFIGURE` is a write control command, so the virtual file system
        // requires write access even when reading a line.
        let mut file = File::open(vfs, task, &path, AccessFlags::READ_WRITE.into())
            .await
            .map_err(Error::FailedToOpenFile)?;

        let request = match action {
            Action::Read { pull } => ConfigureAbi {
                version: ABI_VERSION,
                direction: DIRECTION_INPUT,
                pull,
                ..Default::default()
            },
            Action::Write { level } => ConfigureAbi {
                version: ABI_VERSION,
                direction: DIRECTION_OUTPUT,
                initial_level: level,
                ..Default::default()
            },
        };

        let result = run(context, &mut file, action, &request).await;
        // Closing the last descriptor releases the line back to high impedance.
        let closed = file.close(vfs).await;
        result?;
        closed.map_err(|error| match action {
            Action::Read { .. } => Error::FailedToReadFile(error),
            Action::Write { .. } => Error::FailedToWriteFile(error),
        })
    }
}

async fn run<C: CommandContext>(
    context: &mut C,
    file: &mut File<'static>,
    action: Action,
    request: &ConfigureAbi,
) -> Result<()> {
    file.control(CONFIGURE, request)
        .await
        .map_err(Error::FailedToControlDevice)?;

    match action {
        Action::Read { pull } => {
            // A weak internal resistor needs time to move the level of the line.
            if pull != PULL_NONE {
                xila::task::Manager::sleep(Duration::from_millis(1)).await;
            }
            let mut byte = [0u8; 1];
            let count = file
                .read(&mut byte)
                .await
                .map_err(Error::FailedToReadFile)?;
            let output = match (count, byte[0]) {
                (1, 0) => b"0\n",
                (1, 1) => b"1\n",
                _ => return Err(Error::FailedToReadFile(Kind::InvalidData)),
            };
            context.write_out(output).await
        }
        Action::Write { .. } => wait_for_stop(context).await,
    }
}

#[cfg(feature = "terminal-interrupt")]
async fn wait_for_stop<C: CommandContext>(context: &mut C) -> Result<()> {
    unless_stopped!(context.stop_request(), core::future::pending::<()>(), ());
    Ok(())
}

/// Without `terminal-interrupt`, Control+C sends no signal, so the command also
/// watches standard input. At its end, only the termination signal remains.
#[cfg(not(feature = "terminal-interrupt"))]
async fn wait_for_stop<C: CommandContext>(context: &mut C) -> Result<()> {
    // `Manager::send_signal` wakes the task, so no periodic timer is needed.
    let manager = context.executable_context().task_manager;
    let task = context.task_id();
    let mut terminated = core::future::poll_fn(|_| {
        if manager.termination_requested(task) {
            core::task::Poll::Ready(())
        } else {
            core::task::Poll::Pending
        }
    });
    // One byte at a time leaves the lines after the first one in the input.
    let mut byte = [0; 1];
    loop {
        match select(&mut terminated, context.standard().input().read(&mut byte)).await {
            Either::First(()) => return Ok(()),
            Either::Second(Ok(0)) => break,
            Either::Second(result) => {
                result.map_err(Error::FailedToReadFile)?;
                // The terminal turns Control+C into an empty line. An input
                // without line editing gives the Control+C byte (3).
                if matches!(byte, [b'\n' | b'\r' | 3]) {
                    return Ok(());
                }
            }
        }
    }
    terminated.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_read_and_write_arguments() {
        let parsed = GpioArguments::from_args(["read", "pin4"].into_iter()).unwrap();
        assert_eq!(parse_action(&parsed).unwrap(), Action::Read { pull: 0 });

        let parsed =
            GpioArguments::from_args(["read", "pin4", "--pull", "up"].into_iter()).unwrap();
        assert_eq!(parse_action(&parsed).unwrap(), Action::Read { pull: 1 });

        let parsed =
            GpioArguments::from_args(["read", "pin4", "--pull", "down"].into_iter()).unwrap();
        assert_eq!(parse_action(&parsed).unwrap(), Action::Read { pull: 2 });

        let parsed = GpioArguments::from_args(["write", "pin4", "0"].into_iter()).unwrap();
        assert_eq!(parse_action(&parsed).unwrap(), Action::Write { level: 0 });

        let parsed = GpioArguments::from_args(["write", "pin4", "1"].into_iter()).unwrap();
        assert_eq!(parse_action(&parsed).unwrap(), Action::Write { level: 1 });
    }

    #[test]
    fn rejects_invalid_actions_options_and_values() {
        for arguments in [
            ["toggle", "pin4"].as_slice(),
            ["read", "pin4", "1"].as_slice(),
            ["read", "pin4", "--pull", "none"].as_slice(),
            ["write", "pin4"].as_slice(),
            ["write", "pin4", "2"].as_slice(),
            ["write", "pin4", "1", "--pull", "up"].as_slice(),
        ] {
            let parsed = GpioArguments::from_args(arguments.iter().copied()).unwrap();
            assert!(parse_action(&parsed).is_err(), "{arguments:?}");
        }
    }

    #[test]
    fn rejects_invalid_line_names() {
        for name in ["", ".", "..", "a/b", "../output", "/pin0"] {
            assert!(line_path(name).is_err(), "{name:?}");
        }
        assert_eq!(line_path("pin4").unwrap().as_str(), "/devices/gpio/pin4");
    }
}
