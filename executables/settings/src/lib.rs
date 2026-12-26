#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

xila::internationalization::i18n!("locales");

#[cfg(test)]
mod appearance;
mod error;
#[cfg(feature = "first-boot-assistant")]
mod first_boot;
#[cfg(feature = "session-lock")]
mod session_lock;
mod settings;
mod tabs;

#[cfg(all(test, target_os = "linux"))]
testing_support::instantiate_global_allocator!();

use alloc::boxed::Box;
pub use error::*;
#[cfg(feature = "first-boot-assistant")]
pub use first_boot::*;
#[cfg(feature = "session-lock")]
pub use session_lock::*;
pub use settings::*;

use alloc::string::String;
use alloc::vec::Vec;
use core::num::NonZeroUsize;
use xila::executable::{self, ExecutableContext, ExecutableTrait, Standard};
use xila::task::TaskIdentifier;
use xila::virtual_file_system::VirtualFileSystem;

pub struct SettingsExecutable;

impl SettingsExecutable {
    /// Kept for native callers; the Shell owns shortcut discovery.
    pub async fn new(
        _virtual_file_system: &VirtualFileSystem,
        _task: TaskIdentifier,
    ) -> core::result::Result<Self, String> {
        Ok(Self)
    }
}

impl ExecutableTrait for SettingsExecutable {
    fn main(standard: Standard<'static>, _: Vec<String>) -> executable::MainFuture {
        Box::pin(main(standard.context))
    }
}

/// Settings does not use the standard streams. A parameter would keep them open,
/// and in memory, as long as the window.
pub async fn main(context: &'static ExecutableContext) -> core::result::Result<(), NonZeroUsize> {
    let mut settings = Box::pin(Settings::new(context))
        .await
        .map_err(|_| NonZeroUsize::new(1).unwrap())?;

    let task_manager = context.task_manager;
    let task = task_manager.get_current_task_identifier().await;
    // A stop request wakes the wait for events.
    while !task_manager.termination_requested(task) && settings.handle_events().await {}

    Ok(())
}
