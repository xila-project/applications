#![no_std]

extern crate alloc;

#[cfg(any(feature = "file-actions", feature = "open-file"))]
embedded_i18n::i18n!("locales");
#[cfg(test)]
extern crate std;

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
testing_support::instantiate_global_allocator!();

#[cfg(feature = "file-actions")]
mod actions;
#[cfg(any(feature = "file-actions", feature = "open-file"))]
mod dialog;
mod error;
mod file_manager;
#[cfg(feature = "file-actions")]
mod file_operations;
#[cfg(feature = "open-file")]
mod open;

use alloc::string::String;
use alloc::{boxed::Box, vec::Vec};
use core::num::NonZeroUsize;
use xila::executable::{self, ExecutableContext, ExecutableTrait, Standard};
use xila::task::TaskIdentifier;
use xila::virtual_file_system::VirtualFileSystem;

pub use error::*;
pub use file_manager::*;

pub struct FileManagerExecutable;

impl FileManagerExecutable {
    /// Kept for native callers; launch metadata belongs to the Shell.
    pub async fn new(
        _virtual_file_system: &VirtualFileSystem,
        _task: TaskIdentifier,
    ) -> core::result::Result<Self, String> {
        Ok(Self)
    }
}

impl ExecutableTrait for FileManagerExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(main(standard.context, arguments))
    }
}

/// The first argument, when it is given, is the directory to open.
///
/// The file manager does not use the standard streams. A parameter would keep
/// them open, and in memory, as long as the window.
pub async fn main(
    context: &'static ExecutableContext,
    arguments: Vec<String>,
) -> core::result::Result<(), NonZeroUsize> {
    let directory = arguments.first().map_or("/", String::as_str);
    let mut file_manager = FileManager::new(context, directory)
        .await
        .map_err(|_| NonZeroUsize::new(1).unwrap())?;

    let task_manager = context.task_manager;
    let task = task_manager.get_current_task_identifier().await;
    // A stop request wakes the wait for events.
    while !task_manager.termination_requested(task) && file_manager.handle_events().await {}

    Ok(())
}
