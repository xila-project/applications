#![no_std]
#![cfg(feature = "storage-format")]

extern crate alloc;

#[cfg(test)]
mod tests;

use alloc::{boxed::Box, format, string::String, vec::Vec};
use core::num::NonZeroUsize;
use xila::{
    executable::{ExecutableTrait, MainFuture, Standard},
    file_system::Path,
    io_error,
    virtual_file_system::File,
};

const USAGE: &str = "Usage: format [--yes] DEVICE\n";
const KIND: &str = "littlefs";

pub struct FormatExecutable;

impl ExecutableTrait for FormatExecutable {
    fn main(mut standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(async move {
            let exit = match parse(&arguments) {
                Ok(Command::Help) => write_message(
                    standard.out(),
                    concat!(
                        "Usage: format [--yes] DEVICE\n",
                        "Erase the registered block device and mount a new LittleFS file system.\n",
                        "Type the device path to confirm, or pass --yes.\n",
                    ),
                )
                .await
                .map_err(|_| NonZeroUsize::new(1).unwrap()),
                Ok(Command::Format { device, yes }) => {
                    if let Err(error) = format(&mut standard, device, yes).await {
                        let message = format!("format: {error}\n");
                        let _ = write_message(standard.error(), &message).await;
                        Err(NonZeroUsize::new(1).unwrap())
                    } else {
                        Ok(())
                    }
                }
                Err(()) => {
                    let _ = write_message(standard.error(), USAGE).await;
                    Err(NonZeroUsize::new(2).unwrap())
                }
            };
            let _ = standard.out().flush().await;
            let _ = standard.error().flush().await;
            exit
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Help,
    Format { device: &'a str, yes: bool },
}

fn parse(arguments: &[String]) -> Result<Command<'_>, ()> {
    let (device, yes) = match arguments {
        [help] if help == "--help" => return Ok(Command::Help),
        [device] => (device.as_str(), false),
        [option, device] if option == "--yes" => (device.as_str(), true),
        [device, option] if option == "--yes" => (device.as_str(), true),
        _ => return Err(()),
    };
    let path = Path::from_str(device);
    if !path.is_valid()
        || !path.is_absolute()
        || path.is_root()
        || device.chars().any(char::is_control)
    {
        return Err(());
    }
    Ok(Command::Format { device, yes })
}

async fn confirm(
    expected: &str,
    mut read_byte: impl AsyncFnMut() -> io_error::Result<Option<u8>>,
) -> io_error::Result<bool> {
    let mut remaining = Some(expected.as_bytes());
    let mut carriage_return = false;
    while let Some(byte) = read_byte().await? {
        if byte == b'\n' {
            return Ok(remaining == Some(&[]));
        }
        if byte == b'\r' && remaining == Some(&[]) && !carriage_return {
            carriage_return = true;
        } else {
            remaining = remaining.and_then(|bytes| bytes.strip_prefix(&[byte]));
        }
    }
    Ok(false)
}

async fn format(standard: &mut Standard<'static>, device: &str, yes: bool) -> io_error::Result<()> {
    if !yes {
        let prompt = format!("This erases all files on {device}.\nType {device} to confirm: ");
        write_message(standard.out(), &prompt).await?;
        standard.out().flush().await?;
        let confirmed = confirm(device, async || {
            let mut byte = [0];
            let count = standard.input().read(&mut byte).await?;
            Ok((count != 0).then_some(byte[0]))
        })
        .await?;
        if !confirmed {
            write_message(standard.out(), "\nFormat cancelled.\n").await?;
            return Ok(());
        }
    }

    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let outcome = context
        .virtual_file_system
        .format_block_device(task, device, KIND)
        .await?;
    let message = format!(
        "Formatted {device} as {}. Mounted at {}.\n",
        outcome.kind,
        outcome.mount_point.as_str(),
    );
    write_message(standard.out(), &message).await
}

async fn write_message(file: &mut File<'_>, message: &str) -> io_error::Result<()> {
    let mut pending = message.as_bytes();
    while !pending.is_empty() {
        let count = file.write(pending).await?;
        if count == 0 {
            return Err(io_error::Kind::WriteZero);
        }
        pending = &pending[count..];
    }
    Ok(())
}
