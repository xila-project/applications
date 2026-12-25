#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
testing_support::instantiate_global_allocator!();

xila::internationalization::i18n!("locales");

mod command_input;
mod decoder;
mod device;
mod error;
mod executable;
mod terminal;

use alloc::boxed::Box;
pub use executable::*;

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::{num::NonZeroUsize, time::Duration};
use error::*;
use portable_atomic_util::Arc;
use xila::executable::{ExecutableContext, Standard};
use xila::graphics;
use xila::log;
use xila::task::{self, TaskIdentifier};
use xila::virtual_file_system::ItemStatic;

use crate::{device::TerminalDevice, error::Result, terminal::Terminal};

pub const SHORTCUT: &str = r#"
{
    "name": "Terminal",
    "command": "/applications/executables/terminal",
    "arguments": [],
    "terminal": false,
    "icon_string": ">_",
    "icon_color": [0, 0, 0]
}"#;

/// Device node of one terminal window.
///
/// `/devices` is writable by every user, unlike `/devices/standard_io`, which
/// only root may change. One node per task also keeps terminals independent.
fn device_path(task: TaskIdentifier) -> String {
    alloc::format!("/devices/terminal_{task}")
}

async fn mount_and_open(
    task: TaskIdentifier,
    device: &'static TerminalDevice,
    context: &'static ExecutableContext,
) -> Result<Standard<'static>> {
    let virtual_file_system = context.virtual_file_system;
    let path = device_path(task);
    let path = path.as_str();

    // A stale node may remain if an earlier terminal reused this identifier.
    let _ = virtual_file_system.remove(task, &path).await;

    virtual_file_system
        .mount_static(task, &path, ItemStatic::CharacterDevice(device))
        .await?;

    let standard = Standard::open(&path, &path, &path, task, virtual_file_system, context).await?;

    Ok(standard)
}

async fn inner_main(
    task: TaskIdentifier,
    context: &'static ExecutableContext,
    arguments: Vec<String>,
) -> Result<()> {
    let terminal = Arc::new(Terminal::new(graphics::ffi_manager()).await?);
    // The node needs a `'static` value. It is small, and it frees the terminal.
    let device: &'static TerminalDevice =
        Box::leak(Box::new(TerminalDevice::new(terminal.clone())));

    let result = run_shell(task, &terminal, device, context, arguments).await;

    // A program can still use the terminal, so the window is deleted here. This
    // also ends the input of the child shell, after a stop request too.
    terminal.shut_down().await;
    device.release();

    let path = device_path(task);
    let _ = Box::pin(context.virtual_file_system.remove(task, &path.as_str())).await;

    result
}

/// Run the shell on the terminal until the window closes or a stop request.
///
/// `arguments` is the command that the shell runs. Without arguments, the shell
/// is interactive. The window stays open after the command ends.
async fn run_shell(
    task: TaskIdentifier,
    terminal: &Terminal,
    device: &'static TerminalDevice,
    context: &'static ExecutableContext,
    arguments: Vec<String>,
) -> Result<()> {
    let task_manager = context.task_manager;

    // The launch has a large state, and the loop below lasts as long as the
    // window. The block of the launch is free before the loop starts.
    Box::pin(async move {
        let standard = mount_and_open(task, device, context).await?;

        xila::executable::execute(
            context,
            "/applications/executables/command_line_shell",
            arguments,
            standard,
            None,
        )
        .await?;
        Ok::<_, Error>(())
    })
    .await?;

    while !task_manager.termination_requested(task) && terminal.handle_events().await? {
        task::Manager::sleep(Duration::from_millis(20)).await;
    }

    Ok(())
}

/// Not an `async fn`: it would keep the standard streams two times, as long as
/// the window. The terminal uses only the error stream, to report a failure.
pub fn main(
    standard: Standard<'static>,
    arguments: Vec<String>,
) -> impl Future<Output = core::result::Result<(), NonZeroUsize>> {
    let context = standard.context;
    let (_, _, mut error_stream) = standard.split();

    async move {
        let task = context.task_manager.get_current_task_identifier().await;

        if let Err(error) = inner_main(task, context, arguments).await {
            let _ = error_stream.write_line(error.to_string().as_bytes()).await;
            log::error!("Terminal executable error: {}", error);
            return Err(error.into());
        }

        Ok(())
    }
}
