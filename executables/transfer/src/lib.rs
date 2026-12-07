//! Console responder for the device transfer protocol.

#![no_std]
#![cfg(feature = "development_transfer")]

extern crate alloc;

embedded_i18n::i18n!("locales");

mod responder;

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{fmt::Write, num::NonZeroUsize};
use embedded_i18n::t;
use executable::{ExecutableTrait, MainFuture, Standard};
use file_system::{AccessFlags, CreateFlags, Flags, Kind, Path, Permissions, Statistics};
use task::TaskIdentifier;
use users::{GroupIdentifier, UserIdentifier};

/// Marker file whose presence enables `transfer serve`.
pub const MARKER_PATH: &str = "/configuration/system/device_transfer_enabled";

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
    let [command] = arguments.as_slice() else {
        return Err(usage_error(&mut standard));
    };
    let result = match command.as_str() {
        "serve" if is_enabled(&standard, task).await => responder::serve(&mut standard, task).await,
        "serve" => Err(String::from(t!("errors.disabled"))),
        "enable" => set_enabled(&standard, task, true).await,
        "disable" => set_enabled(&standard, task, false).await,
        "status" => {
            let state = if is_enabled(&standard, task).await {
                t!("status.enabled")
            } else {
                t!("status.disabled")
            };
            let _ = writeln!(standard.out(), "{state}");
            Ok(())
        }
        "--help" | "-h" | "help" => {
            let _ = writeln!(standard.out(), "{}", t!("help.usage"));
            Ok(())
        }
        _ => return Err(usage_error(&mut standard)),
    };
    result.map_err(|message| {
        let _ = writeln!(standard.error(), "transfer: {message}");
        NonZeroUsize::MIN
    })
}

fn usage_error(standard: &mut Standard<'_>) -> NonZeroUsize {
    let _ = writeln!(standard.error(), "{}", t!("help.usage"));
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

async fn is_enabled(standard: &Standard<'static>, task: TaskIdentifier) -> bool {
    check_marker_parent(standard, task).await
        && standard
            .context
            .virtual_file_system
            .get_link_statistics_for_task(task, &MARKER_PATH)
            .await
            .is_ok_and(|statistics| root_controls(statistics, Kind::File))
}

async fn set_enabled(
    standard: &Standard<'static>,
    task: TaskIdentifier,
    enabled: bool,
) -> Result<(), String> {
    if !matches!(
        standard.context.task_manager.get_user(task).await,
        Ok(UserIdentifier::ROOT)
    ) || !responder::session_is_privileged(standard, task).await
    {
        return Err(String::from(t!("errors.root_required")));
    }
    if !check_marker_parent(standard, task).await {
        return Err(String::from(t!("errors.marker_parent")));
    }
    let file_system = standard.context.virtual_file_system;
    let result = if enabled {
        match file_system
            .open_with_permissions(
                &MARKER_PATH,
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
            Err(io_error::Kind::AlreadyExists) if is_enabled(standard, task).await => Ok(()),
            Err(error) => Err(error),
        }
    } else {
        match file_system.remove(task, Path::from_str(MARKER_PATH)).await {
            Err(io_error::Kind::NotFound) => Ok(()),
            result => result,
        }
    };
    result.map_err(|error| {
        alloc::format!(
            "{}",
            t!("errors.marker_update", path = MARKER_PATH, error = error)
        )
    })
}
