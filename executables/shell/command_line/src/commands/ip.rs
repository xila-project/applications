use crate::error::{Error, Result};
use alloc::string::String;
use core::fmt::Write;
use getargs_derive::GetArgs;
use xila::io_error::Kind;
use xila::{
    file_system::{AccessFlags, Path},
    network::{GET_IP_ADDRESS, GET_IP_ADDRESS_COUNT, GET_ROUTE, GET_ROUTE_COUNT, GET_STATE},
    virtual_file_system::{Directory, File, VirtualFileSystem},
};
use xila_network_control::read_when_free;

use super::{CommandContext, UserCommand};

pub struct IpCommand;

impl UserCommand for IpCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        _paths: &str,
    ) -> crate::Result<(), crate::Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext,
    {
        execute_ip(context, options).await
    }
}

#[derive(GetArgs)]
#[command(name = "ip", about = "Show network addresses or routes.")]
pub(super) struct IpArguments<'a> {
    command: &'a str,
}

async fn open_interface<C: CommandContext>(context: &C, interface: &str) -> Result<File<'static>> {
    let executable_context = context.executable_context();
    let virtual_file_system = &executable_context.virtual_file_system;
    let task = executable_context
        .task_manager
        .get_current_task_identifier()
        .await;
    let path = Path::NETWORK_DEVICES
        .join(interface)
        .ok_or(Error::FailedToJoinPath)?;

    File::open(virtual_file_system, task, &path, AccessFlags::Read.into())
        .await
        .map_err(Error::FailedToOpenFile)
}

/// The route lines of one interface, with one probe for each command.
fn read_routes(interface: &str, file: &mut File<'_>) -> Result<String, Kind> {
    let file = file.as_synchronous_file_mut();
    let mut lines = String::new();
    let count = match file.control(GET_ROUTE_COUNT, &()) {
        Ok(count) => count,
        // Not an interface, such as the HTTP client devices.
        Err(Kind::Unsupported) => return Ok(lines),
        Err(error) => return Err(error),
    };

    for index in 0..count {
        let route = file.control(GET_ROUTE, &index)?;
        let route = xila::network::Route::try_from(route)?;
        // A write to a `String` does not fail.
        let _ = writeln!(
            lines,
            "{} via {} device {}",
            route.cidr, route.via_router, interface
        );
    }

    Ok(lines)
}

async fn show_routes<C: CommandContext>(
    context: &mut C,
    virtual_file_system: &VirtualFileSystem,
    task: xila::task::TaskIdentifier,
) -> crate::Result<()> {
    let mut directory = Directory::open(virtual_file_system, task, Path::NETWORK_DEVICES)
        .await
        .map_err(Error::FailedToOpenDirectory)?;

    while let Some(entry) = directory
        .read()
        .await
        .map_err(Error::FailedToReadDirectoryEntry)?
    {
        if entry.name == "." || entry.name == ".." {
            continue;
        }

        let mut file = open_interface(context, &entry.name).await?;
        let mut lines = String::new();
        read_when_free(&mut || {
            lines = read_routes(&entry.name, &mut file)?;
            Ok(())
        })
        .await
        .map_err(Error::FailedToOpenFile)?;
        context.write_out_fmt(format_args!("{lines}")).await?;
    }

    Ok(())
}

/// The address lines of one interface, with one probe for each command.
fn read_addresses(file: &mut File<'_>) -> Result<String, Kind> {
    let file = file.as_synchronous_file_mut();
    let mut lines = String::new();

    for index in 0..file.control(GET_IP_ADDRESS_COUNT, &())? {
        let address = file.control(GET_IP_ADDRESS, &index)?;
        let address = xila::network::IpCidr::try_from(address)?;
        // A write to a `String` does not fail.
        let _ = writeln!(lines, "   {address} ");
    }

    Ok(lines)
}

async fn show_address<C: CommandContext>(
    context: &mut C,
    virtual_file_system: &VirtualFileSystem,
    task: xila::task::TaskIdentifier,
) -> crate::Result<()> {
    let mut directory = Directory::open(virtual_file_system, task, Path::NETWORK_DEVICES)
        .await
        .map_err(Error::FailedToOpenDirectory)?;

    let mut index = 1;

    while let Some(entry) = directory
        .read()
        .await
        .map_err(Error::FailedToReadDirectoryEntry)?
    {
        if entry.name == "." || entry.name == ".." {
            continue;
        }

        let mut file = open_interface(context, &entry.name).await?;

        let state = match file.control(GET_STATE, &()).await {
            Ok(state) => state,
            // Not an interface, such as the HTTP client devices.
            Err(Kind::Unsupported) => continue,
            Err(error) => return Err(Error::FailedToOpenFile(error)),
        };
        let state =
            bool::try_from(state).map_err(|_| Error::FailedToOpenFile(Kind::InvalidArgument))?;
        let state = if state { "Enabled" } else { "Disabled" };

        let status = file
            .control(xila::network::IS_LINK_UP, &())
            .await
            .map_err(Error::FailedToOpenFile)?;
        let status =
            bool::try_from(status).map_err(|_| Error::FailedToOpenFile(Kind::InvalidArgument))?;
        let status: &str = if status { "Up" } else { "Down" };

        let hardware_address = match file.control(xila::network::GET_HARDWARE_ADDRESS, &()).await {
            Ok(address) => Some(address),
            // An interface without Ethernet frames, such as a TUN device.
            Err(Kind::Unsupported) => None,
            Err(error) => return Err(Error::FailedToOpenFile(error)),
        };

        let maximum_transmission_unit = file
            .control(xila::network::GET_MAXIMUM_TRANSMISSION_UNIT, &())
            .await
            .map_err(Error::FailedToOpenFile)?;

        context
            .write_out_fmt(format_args!(
                "{}. {} [{}, {}, MTU: {}]\n",
                index, entry.name, state, status, maximum_transmission_unit
            ))
            .await?;
        if let Some([a, b, c, d, e, f]) = hardware_address {
            context
                .write_out_fmt(format_args!(
                    "   Hardware Address: {a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}\n"
                ))
                .await?;
        }

        let mut lines = String::new();
        read_when_free(&mut || {
            lines = read_addresses(&mut file)?;
            Ok(())
        })
        .await
        .map_err(Error::FailedToOpenFile)?;
        context.write_out_fmt(format_args!("{lines}")).await?;

        index += 1;
    }

    Ok(())
}

async fn execute_ip<'a, I, C>(
    context: &mut C,
    options: &mut getargs::Options<&'a str, I>,
) -> crate::Result<(), crate::Error<'a>>
where
    I: Iterator<Item = &'a str>,
    C: CommandContext,
{
    let IpArguments { command } = IpArguments::parse(options)?;

    let executable_context = context.executable_context();
    let virtual_file_system = &executable_context.virtual_file_system;
    let task = executable_context
        .task_manager
        .get_current_task_identifier()
        .await;

    match command {
        "address" | "a" => show_address(context, virtual_file_system, task).await?,
        "route" | "r" => show_routes(context, virtual_file_system, task).await?,
        _ => return Err(crate::Error::InvalidOption),
    }

    Ok(())
}
