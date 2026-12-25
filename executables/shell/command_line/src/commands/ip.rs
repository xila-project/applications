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
#[cfg_attr(
    not(feature = "static-address"),
    command(name = "ip", about = "Show network addresses or routes.")
)]
#[cfg_attr(
    feature = "static-address",
    command(
        name = "ip",
        about = "Show network addresses or routes. Root can change an interface with address set INTERFACE ADDRESS/PREFIX [gateway ADDRESS] [dns ADDRESS], or address dhcp INTERFACE. Then use address to see the address and route to see the gateway. No command shows the name server or the DHCP state."
    )
)]
pub(super) struct IpArguments<'a> {
    command: &'a str,
    /// The change of an interface, after `address`.
    #[cfg(feature = "static-address")]
    arguments: getargs_derive::Values<&'a str, 7>,
}

#[cfg(feature = "static-address")]
#[derive(Debug, Clone)]
pub enum StaticAddressError {
    Invalid(xila_network_control::static_address::Invalid),
    /// A static request failed: the interface returns to DHCP.
    ApplyFailed(Kind),
    SaveFailed(Kind),
}

#[cfg(feature = "static-address")]
impl core::fmt::Display for StaticAddressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use xila::internationalization::t;
        use xila_network_control::static_address::Invalid::*;
        match self {
            Self::Invalid(Address) => f.write_str(t!("ip.address.invalid_address")),
            Self::Invalid(Gateway) => f.write_str(t!("ip.address.invalid_gateway")),
            Self::Invalid(GatewayOutside) => f.write_str(t!("ip.address.gateway_outside")),
            Self::Invalid(NameServer) => f.write_str(t!("ip.address.invalid_server")),
            Self::ApplyFailed(error) => write!(f, "{} ({error})", t!("ip.address.apply_failed")),
            Self::SaveFailed(error) => write!(f, "{} ({error})", t!("ip.address.save_failed")),
        }
    }
}

/// `WRITE` is a constant, so that a build without `static-address` has the
/// read-only instance only.
async fn open_interface<C: CommandContext, const WRITE: bool>(
    context: &C,
    interface: &str,
) -> Result<File<'static>> {
    let executable_context = context.executable_context();
    let virtual_file_system = &executable_context.virtual_file_system;
    let task = executable_context
        .task_manager
        .get_current_task_identifier()
        .await;
    let path = Path::NETWORK_DEVICES
        .join(interface)
        .ok_or(Error::FailedToJoinPath)?;

    let access = if WRITE {
        AccessFlags::READ_WRITE
    } else {
        AccessFlags::Read
    };

    File::open(virtual_file_system, task, &path, access.into())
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

        let mut file = open_interface::<_, false>(context, &entry.name).await?;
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

        let mut file = open_interface::<_, false>(context, &entry.name).await?;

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

#[cfg(feature = "static-address")]
async fn configure_address<'a, C: CommandContext>(
    context: &mut C,
    virtual_file_system: &VirtualFileSystem,
    task: xila::task::TaskIdentifier,
    arguments: &[&'a str],
) -> crate::Result<(), crate::Error<'a>> {
    use xila_network_control::static_address;
    let (interface, values) = match *arguments {
        ["dhcp", interface] => (interface, None),
        ["set", interface, address, ref options @ ..] => {
            let (mut gateway, mut name_server) = (None, None);
            for option in options.chunks(2) {
                match *option {
                    ["gateway", value] if gateway.is_none() => gateway = Some(value),
                    ["dns", value] if name_server.is_none() => name_server = Some(value),
                    _ => return Err(Error::InvalidOption),
                }
            }
            let gateway = gateway.unwrap_or("");
            let name_server = name_server.unwrap_or("");
            (interface, Some((address, gateway, name_server)))
        }
        _ => return Err(Error::InvalidOption),
    };
    let executable = context.executable_context();
    if executable
        .task_manager
        .get_user(task)
        .map_err(Error::FailedToGetTaskUser)?
        != xila::users::UserIdentifier::ROOT
    {
        return Err(Error::NotRoot);
    }
    let request = match values {
        None => static_address::Request::Dhcp,
        Some((address, gateway, name_server)) => {
            static_address::check(address, gateway, name_server)
                .map_err(|invalid| Error::StaticAddress(StaticAddressError::Invalid(invalid)))?
        }
    };
    let mut file = open_interface::<_, true>(context, interface).await?;
    let can_save = static_address::can_save(executable, &mut file)
        .await
        .map_err(Error::FailedToControlDevice)?;
    let applied = static_address::apply(&mut file, request).await;
    let saved = if applied.is_ok() && can_save {
        static_address::save_configuration(executable, interface).await
    } else {
        None
    };
    let closed = file.close(virtual_file_system).await;
    applied.map_err(|error| match request {
        static_address::Request::Dhcp => Error::FailedToControlDevice(error),
        _ => Error::StaticAddress(StaticAddressError::ApplyFailed(error)),
    })?;
    closed.map_err(Error::FailedToOpenFile)?;
    if !can_save {
        context
            .write_out_fmt(format_args!(
                "{}\n",
                xila::internationalization::t!("ip.address.not_saved")
            ))
            .await?;
    } else if let Some(Err(error)) = saved {
        return Err(Error::StaticAddress(StaticAddressError::SaveFailed(error)));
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
    let IpArguments {
        command,
        #[cfg(feature = "static-address")]
        arguments,
    } = IpArguments::parse(options)?;

    let executable_context = context.executable_context();
    let virtual_file_system = &executable_context.virtual_file_system;
    let task = executable_context
        .task_manager
        .get_current_task_identifier()
        .await;

    match command {
        #[cfg(feature = "static-address")]
        "address" | "a" if !arguments.is_empty() => {
            configure_address(context, virtual_file_system, task, &arguments).await?
        }
        "address" | "a" => show_address(context, virtual_file_system, task).await?,
        #[cfg(feature = "static-address")]
        "route" | "r" if !arguments.is_empty() => return Err(crate::Error::InvalidOption),
        "route" | "r" => show_routes(context, virtual_file_system, task).await?,
        _ => return Err(crate::Error::InvalidOption),
    }

    Ok(())
}

#[cfg(all(
    test,
    feature = "static-address",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::{super::tests::HelpContext, *};
    use alloc::{string::ToString, vec::Vec};
    use xila::{internationalization::t, network::STORES_CONFIGURATION, users::UserIdentifier};
    use xila_network_control::static_address::{self, Invalid};

    #[task::test]
    async fn configures_static_address_and_dhcp() {
        use drivers_core::wifi::{MockWifiConfiguration, MockWifiController};
        let standard = testing::initialize(true, true).await;
        let (tasks, files) = (
            standard.context.task_manager,
            standard.context.virtual_file_system,
        );
        let task = tasks.get_current_task_identifier().await;
        let mut shell = HelpContext {
            executable_context: Some(standard.context),
            task: Some(task),
            ..Default::default()
        };
        macro_rules! run {
            ($line:expr) => {{
                let arguments: Vec<&str> = $line.split_whitespace().collect();
                execute_ip(
                    &mut shell,
                    &mut getargs::Options::new(arguments.into_iter()),
                )
                .await
            }};
        }
        macro_rules! configuration {
            ($name:expr) => {{
                let mut file = open_interface::<_, false>(&shell, $name).await.unwrap();
                let configuration = static_address::read(&mut file).await.unwrap();
                file.close(files).await.unwrap();
                configuration
            }};
        }
        for line in [
            "address set",
            "address set t 10.0.0.2/24 gateway",
            "address set t 10.0.0.2/24 bad 1.1.1.1",
            "address set t 10.0.0.2/24 dns 1.1.1.1 dns 1.1.1.2",
            "address dhcp",
            "address dhcp t x",
            "address other",
            "address set t 10.0.0.2/24 gateway 10.0.0.1 extra",
        ] {
            assert!(matches!(run!(line), Err(Error::InvalidOption)), "{line}");
        }
        let user = xila::users::UserIdentifier::new(1000);
        tasks.set_user(task, user).unwrap();
        assert!(matches!(
            run!("address set t 10.0.0.2/24"),
            Err(Error::NotRoot)
        ));
        assert!(matches!(run!("address dhcp t"), Err(Error::NotRoot)));
        tasks.set_user(task, UserIdentifier::ROOT).unwrap();
        for (line, expected) in [
            ("address set t 10.0.0.2/31", Invalid::Address),
            (
                "address set t 10.0.0.2/24 gateway 10.0.1.1",
                Invalid::GatewayOutside,
            ),
            (
                "address set t 10.0.0.2/24 gateway 10.0.0.2",
                Invalid::Gateway,
            ),
            (
                "address set t 10.0.0.2/24 dns 127.0.0.1",
                Invalid::NameServer,
            ),
        ] {
            assert!(
                matches!(run!(line), Err(Error::StaticAddress(StaticAddressError::Invalid(found))) if found == expected),
                "{line}"
            );
        }
        let manager = standard.context.network_manager.unwrap();
        let (device, controller) = xila::network::create_loopback_device();
        manager
            .mount_interface(task, "test0", device, controller, None)
            .await
            .unwrap();
        let not_saved = t!("ip.address.not_saved").to_string();
        run!("address set test0 10.0.0.2/24 dns 1.1.1.1 gateway 10.0.0.1").unwrap();
        assert!(shell.output.contains(&not_saved));
        assert_eq!(
            configuration!("test0").address,
            Some(("10.0.0.2".parse().unwrap(), 24))
        );
        assert_eq!(
            (
                configuration!("test0").dhcp,
                configuration!("test0").gateway,
                configuration!("test0").name_server
            ),
            (
                false,
                Some("10.0.0.1".parse().unwrap()),
                Some("1.1.1.1".parse().unwrap())
            )
        );
        shell.output.clear();
        run!("address dhcp test0").unwrap();
        assert!(shell.output.contains(&not_saved) && configuration!("test0").dhcp);
        let (controller, _runner) = MockWifiController::new(MockWifiConfiguration::demo()).unwrap();
        let (device, _) = xila::network::create_loopback_device();
        manager
            .mount_interface(task, "wlan0", device, controller, None)
            .await
            .unwrap();
        shell.output.clear();
        run!("address set wlan0 10.0.0.2/24 gateway 10.0.0.1").unwrap();
        if !STORES_CONFIGURATION {
            return assert!(shell.output.contains(&not_saved));
        }
        let mut stored = Vec::new();
        File::read_from_path(
            files,
            task,
            "/configuration/system/network-wlan0.json",
            &mut stored,
        )
        .await
        .unwrap();
        assert!(String::from_utf8(stored).unwrap().contains("10.0.0.2"));
        files
            .create_directory(task, &"/configuration/system/network-wlan0.json.new")
            .await
            .unwrap();
        shell.output.clear();
        assert!(matches!(
            run!("address set wlan0 10.0.0.3/24"),
            Err(Error::StaticAddress(StaticAddressError::SaveFailed(_)))
        ));
        assert_eq!(
            configuration!("wlan0").address,
            Some(("10.0.0.3".parse().unwrap(), 24))
        );
    }
}
