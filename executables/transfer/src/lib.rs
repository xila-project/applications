//! Console responder for the device transfer protocol.

#![no_std]
#![cfg(feature = "console_management")]

extern crate alloc;

embedded_i18n::i18n!("locales");

mod responder;

use alloc::{boxed::Box, string::String, vec::Vec};
use core::num::NonZeroUsize;
use embedded_i18n::t;
use executable::{ExecutableTrait, MainFuture, Standard};
use file_system::{AccessFlags, CreateFlags, Flags, Kind, Path, Permissions, Statistics};
use task::TaskIdentifier;
use users::{GroupIdentifier, UserIdentifier};

/// Marker file whose presence enables `transfer serve`.
pub const MARKER_PATH: &str = "/configuration/system/device_transfer_enabled";

/// Marker file whose presence, with [`MARKER_PATH`], enables console debugging.
#[cfg(feature = "development_debugging")]
pub const DEBUGGING_MARKER_PATH: &str = "/configuration/system/device_debugging_enabled";

/// What a marker file enables. Without debugging, the type has one value and
/// no size.
#[derive(Clone, Copy)]
enum Service {
    Transfer,
    #[cfg(feature = "development_debugging")]
    Debugging,
}

impl Service {
    fn marker_path(self) -> &'static &'static str {
        match self {
            Self::Transfer => &MARKER_PATH,
            #[cfg(feature = "development_debugging")]
            Self::Debugging => &DEBUGGING_MARKER_PATH,
        }
    }
}

pub struct TransferExecutable;

impl ExecutableTrait for TransferExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> MainFuture {
        Box::pin(main(standard, arguments))
    }
}

async fn main(mut standard: Standard<'static>, arguments: Vec<String>) -> Result<(), NonZeroUsize> {
    let task = standard
        .context
        .task_manager
        .get_current_task_identifier()
        .await;
    let words = arguments.as_slice();
    #[cfg(not(feature = "development_debugging"))]
    let service = Service::Transfer;
    // `debugging` after a command other than `serve` selects its marker.
    #[cfg(feature = "development_debugging")]
    let (words, service) = match words {
        [command, name] if name == "debugging" && command != "serve" => {
            (&words[..1], Service::Debugging)
        }
        _ => (words, Service::Transfer),
    };
    let (command, hello) = match words {
        [command] => (command.as_str(), None),
        // The login shell gives the `Hello` that it received.
        [command, hello] if command == "sign-in" => ("serve", Some(hello.as_str())),
        _ => return Err(usage_error(&mut standard).await),
    };
    let result = match command {
        "serve" => {
            let refusal = if hello.is_none() {
                (!is_enabled(&standard, task, service).await).then_some(t!("errors.disabled"))
            } else {
                // The sign-in reads the accounts.
                let user = standard.context.task_manager.get_user(task);
                (user != Ok(UserIdentifier::ROOT)).then_some(t!("errors.root_required"))
            };
            match refusal {
                Some(refusal) => Err(String::from(refusal)),
                None => responder::serve(&mut standard, task, hello).await,
            }
        }
        "enable" => set_enabled(&standard, task, service, true).await,
        "disable" => set_enabled(&standard, task, service, false).await,
        "status" => {
            let state = if is_enabled(&standard, task, service).await {
                t!("status.enabled")
            } else {
                t!("status.disabled")
            };
            let _ = standard.out().write_line(state.as_bytes()).await;
            Ok(())
        }
        "--help" | "-h" | "help" => {
            let _ = standard.out().write_line(t!("help.usage").as_bytes()).await;
            #[cfg(feature = "development_debugging")]
            let _ = standard
                .out()
                .write_line(t!("help.debugging").as_bytes())
                .await;
            Ok(())
        }
        _ => return Err(usage_error(&mut standard).await),
    };
    if let Err(message) = result {
        let message = alloc::format!("transfer: {message}");
        let _ = standard.error().write_line(message.as_bytes()).await;
        return Err(NonZeroUsize::MIN);
    }
    Ok(())
}

async fn usage_error(standard: &mut Standard<'_>) -> NonZeroUsize {
    let _ = standard
        .error()
        .write_line(t!("help.usage").as_bytes())
        .await;
    #[cfg(feature = "development_debugging")]
    let _ = standard
        .error()
        .write_line(t!("help.debugging").as_bytes())
        .await;
    NonZeroUsize::new(2).unwrap()
}

fn root_controls(statistics: Statistics, kind: Kind) -> bool {
    let untrusted_write_bits =
        if kind == Kind::Directory && statistics.group == GroupIdentifier::ROOT {
            0o002
        } else {
            0o022
        };
    statistics.kind == kind
        && statistics.user == UserIdentifier::ROOT
        && statistics.permissions.as_u16() & untrusted_write_bits == 0
}

async fn check_marker_parent(standard: &Standard<'static>, task: TaskIdentifier) -> bool {
    let file_system = standard.context.virtual_file_system;
    for directory in ["/", "/configuration", "/configuration/system"] {
        if !file_system
            .get_link_statistics_for_task(task, &directory)
            .await
            .is_ok_and(|statistics| root_controls(statistics, Kind::Directory))
        {
            return false;
        }
    }
    true
}

async fn is_enabled(standard: &Standard<'static>, task: TaskIdentifier, service: Service) -> bool {
    check_marker_parent(standard, task).await
        && standard
            .context
            .virtual_file_system
            .get_link_statistics_for_task(task, service.marker_path())
            .await
            .is_ok_and(|statistics| root_controls(statistics, Kind::File))
}

async fn set_enabled(
    standard: &Standard<'static>,
    task: TaskIdentifier,
    service: Service,
    enabled: bool,
) -> Result<(), String> {
    if !matches!(
        standard.context.task_manager.get_user(task),
        Ok(UserIdentifier::ROOT)
    ) || !responder::session_is_privileged(standard, task).await
    {
        return Err(String::from(t!("errors.root_required")));
    }
    update_marker(standard, task, service, enabled).await
}

/// Create or remove a marker file. The caller must check that the user is
/// permitted to do this.
async fn update_marker(
    standard: &Standard<'static>,
    task: TaskIdentifier,
    service: Service,
    enabled: bool,
) -> Result<(), String> {
    if !check_marker_parent(standard, task).await {
        return Err(String::from(t!("errors.marker_parent")));
    }
    let file_system = standard.context.virtual_file_system;
    let result = if enabled {
        match file_system
            .open_with_permissions(
                service.marker_path(),
                Flags::new(
                    AccessFlags::Write,
                    Some(CreateFlags::CREATE_EXCLUSIVE),
                    None,
                ),
                task,
                Permissions::from_octal(0o644).unwrap(),
            )
            .await
        {
            Ok(file) => file.close(file_system).await,
            Err(io_error::Kind::AlreadyExists) if is_enabled(standard, task, service).await => {
                Ok(())
            }
            Err(error) => Err(error),
        }
    } else {
        match file_system
            .remove(task, Path::from_str(service.marker_path()))
            .await
        {
            Err(io_error::Kind::NotFound) => Ok(()),
            result => result,
        }
    };
    result.map_err(|error| {
        alloc::format!(
            "{}",
            t!(
                "errors.marker_update",
                path = *service.marker_path(),
                error = error
            )
        )
    })
}
