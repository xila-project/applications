//! Validation, application and persistence of a static IPv4 configuration.

use core::net::Ipv4Addr;
use io_error::Result;
use xila::{
    executable::ExecutableContext,
    network::{
        ADD_DNS_SERVER, ADD_IP_ADDRESS, ADD_ROUTE, GET_DHCP_STATE, GET_DNS_SERVER,
        GET_DNS_SERVER_COUNT, GET_IP_ADDRESS, GET_IP_ADDRESS_COUNT, GET_KIND, GET_ROUTE,
        GET_ROUTE_COUNT, InterfaceKind, IpAddress, IpAddressAbi, IpCidr, IpCidrAbi,
        REMOVE_DNS_SERVER, REMOVE_IP_ADDRESS, REMOVE_ROUTE, Route, RouteAbi, SET_DHCP_STATE,
        STORES_CONFIGURATION,
    },
    users::UserIdentifier,
    virtual_file_system::{File, SynchronousFile},
};

use crate::read_when_free;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Configuration {
    pub dhcp: bool,
    pub address: Option<(Ipv4Addr, u8)>,
    pub gateway: Option<Ipv4Addr>,
    pub name_server: Option<Ipv4Addr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Static {
        address: Ipv4Addr,
        prefix: u8,
        gateway: Option<Ipv4Addr>,
        name_server: Option<Ipv4Addr>,
    },
    Dhcp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Address,
    Gateway,
    GatewayOutside,
    NameServer,
}

/// An address that one host can have.
fn is_host(address: Ipv4Addr) -> bool {
    let first = address.octets()[0];
    first != 0 && first != 127 && first < 224
}

/// Check the three fields. An empty gateway or name server is absent.
pub fn check(
    address: &str,
    gateway: &str,
    name_server: &str,
) -> core::result::Result<Request, Invalid> {
    let (address, prefix) = address.trim().split_once('/').ok_or(Invalid::Address)?;
    let address: Ipv4Addr = address.parse().map_err(|_| Invalid::Address)?;
    let prefix: u8 = prefix.parse().map_err(|_| Invalid::Address)?;
    if !(1..=30).contains(&prefix) || !is_host(address) {
        return Err(Invalid::Address);
    }
    let mask = u32::MAX << (32 - prefix);
    // The first and the last address of a network are not hosts.
    let is_edge = |value: Ipv4Addr| {
        let host = u32::from(value) & !mask;
        host == 0 || host == !mask
    };
    if is_edge(address) {
        return Err(Invalid::Address);
    }
    let optional = |text: &str, invalid| match text.trim() {
        "" => Ok(None),
        text => text
            .parse()
            .ok()
            .filter(|value| is_host(*value))
            .map(Some)
            .ok_or(invalid),
    };
    let gateway = optional(gateway, Invalid::Gateway)?;
    if let Some(gateway) = gateway {
        if u32::from(gateway) & mask != u32::from(address) & mask {
            return Err(Invalid::GatewayOutside);
        }
        if gateway == address || is_edge(gateway) {
            return Err(Invalid::Gateway);
        }
    }
    let name_server = optional(name_server, Invalid::NameServer)?;
    Ok(Request::Static {
        address,
        prefix,
        gateway,
        name_server,
    })
}

/// Read the present IPv4 configuration of an interface.
pub async fn read(file: &mut File<'_>) -> Result<Configuration> {
    let file = file.as_synchronous_file_mut();
    let mut configuration = Configuration::default();
    read_when_free(&mut || {
        configuration = read_once(file)?;
        Ok(())
    })
    .await?;
    Ok(configuration)
}

fn read_once(file: &mut SynchronousFile<'_>) -> Result<Configuration> {
    let mut configuration = Configuration {
        dhcp: file.control(GET_DHCP_STATE, &())? != 0,
        ..Default::default()
    };
    for index in 0..file.control(GET_IP_ADDRESS_COUNT, &())? {
        let address = IpCidr::try_from(file.control(GET_IP_ADDRESS, &index)?)?;
        if let IpCidr::IPv4(cidr) = address {
            let address = Ipv4Addr::from(cidr.address.into_inner());
            configuration.address = Some((address, cidr.prefix_length));
            break;
        }
    }
    for index in 0..file.control(GET_ROUTE_COUNT, &())? {
        let route = Route::try_from(file.control(GET_ROUTE, &index)?)?;
        if let IpAddress::IPv4(router) = route.via_router {
            configuration.gateway = Some(router.into_inner().into());
            break;
        }
    }
    for index in 0..file.control(GET_DNS_SERVER_COUNT, &())? {
        let server = IpAddress::try_from(file.control(GET_DNS_SERVER, &index)?)?;
        if let IpAddress::IPv4(server) = server {
            configuration.name_server = Some(server.into_inner().into());
            break;
        }
    }
    Ok(configuration)
}

/// Stop DHCP and remove each IPv4 address, route and name server.
fn clear(file: &mut SynchronousFile<'_>) -> Result<()> {
    // This removes what the lease owns.
    file.control(SET_DHCP_STATE, &0)?;
    // From the last index, so that a removal does not move a later entry.
    for index in (0..file.control(GET_IP_ADDRESS_COUNT, &())?).rev() {
        let address = IpCidr::try_from(file.control(GET_IP_ADDRESS, &index)?)?;
        if matches!(address, IpCidr::IPv4(_)) {
            file.control(REMOVE_IP_ADDRESS, &index)?;
        }
    }
    for index in (0..file.control(GET_ROUTE_COUNT, &())?).rev() {
        let route = Route::try_from(file.control(GET_ROUTE, &index)?)?;
        if matches!(route.via_router, IpAddress::IPv4(_)) {
            file.control(REMOVE_ROUTE, &index)?;
        }
    }
    for index in (0..file.control(GET_DNS_SERVER_COUNT, &())?).rev() {
        let server = IpAddress::try_from(file.control(GET_DNS_SERVER, &index)?)?;
        if matches!(server, IpAddress::IPv4(_)) {
            file.control(REMOVE_DNS_SERVER, &index)?;
        }
    }
    Ok(())
}

fn use_dhcp(file: &mut SynchronousFile<'_>) -> Result<()> {
    let cleared = clear(file);
    // Start DHCP also when a removal failed.
    file.control(SET_DHCP_STATE, &1)?;
    cleared
}

fn set(file: &mut SynchronousFile<'_>, request: Request) -> Result<()> {
    let Request::Static {
        address,
        prefix,
        gateway,
        name_server,
    } = request
    else {
        return use_dhcp(file);
    };
    clear(file)?;
    let address = IpCidr::new_ipv4(address.octets(), prefix);
    file.control(ADD_IP_ADDRESS, &IpCidrAbi::from(address))?;
    if let Some(gateway) = gateway {
        let route = Route::new_default_ipv4(gateway.octets());
        file.control(ADD_ROUTE, &RouteAbi::from(route))?;
    }
    if let Some(name_server) = name_server {
        let server = IpAddress::new_ipv4(name_server.octets());
        file.control(ADD_DNS_SERVER, &IpAddressAbi::from(server))?;
    }
    Ok(())
}

/// Apply a request. A static configuration that fails part way leaves DHCP
/// active, so that the interface stays reachable.
///
/// The commands are sent without an await between them. If the network stack is
/// busy, all of them start again, at most [`crate::ATTEMPTS`] times. This is
/// safe, because each try first removes what an earlier try added.
pub async fn apply(file: &mut File<'_>, request: Request) -> Result<()> {
    let file = file.as_synchronous_file_mut();
    let result = read_when_free(&mut || set(file, request)).await;
    if result.is_err() && request != Request::Dhcp {
        read_when_free(&mut || use_dhcp(file)).await?;
    }
    result
}

/// Whether `Manager::save_configuration` accepts this user and this interface.
pub async fn can_save(context: &ExecutableContext, file: &mut File<'_>) -> Result<bool> {
    if !STORES_CONFIGURATION || context.network_manager.is_none() {
        return Ok(false);
    }
    let task = context.task_manager.get_current_task_identifier().await;
    let file = file.as_synchronous_file_mut();
    let mut kind = Default::default();
    read_when_free(&mut || {
        kind = file.control(GET_KIND, &())?;
        Ok(())
    })
    .await?;
    let kind = InterfaceKind::try_from(kind);
    Ok(
        context.task_manager.get_user(task) == Ok(UserIdentifier::ROOT)
            && matches!(kind, Ok(InterfaceKind::Ethernet | InterfaceKind::WiFi)),
    )
}

/// Save the active configuration of `interface` when persistent storage is enabled.
pub async fn save_configuration(
    context: &ExecutableContext,
    interface: &str,
) -> Option<Result<()>> {
    if !STORES_CONFIGURATION {
        return None;
    }
    let manager = context.network_manager?;
    let task = context.task_manager.get_current_task_identifier().await;
    Some(manager.save_configuration(task, interface).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn accepts_a_host_with_and_without_optional_fields() {
        assert_eq!(
            check(" 192.168.1.10/24 ", "192.168.1.1", "1.1.1.1"),
            Ok(Request::Static {
                address: address("192.168.1.10"),
                prefix: 24,
                gateway: Some(address("192.168.1.1")),
                name_server: Some(address("1.1.1.1")),
            })
        );
        assert_eq!(
            check("10.0.0.2/30", "", " "),
            Ok(Request::Static {
                address: address("10.0.0.2"),
                prefix: 30,
                gateway: None,
                name_server: None,
            })
        );
    }

    #[test]
    fn rejects_wrong_fields() {
        for text in [
            "",
            "192.168.1.10",
            "192.168.1.10/0",
            "192.168.1.10/31",
            "192.168.1.10/32",
            "192.168.1.0/24",
            "192.168.1.255/24",
            "0.1.2.3/24",
            "127.0.0.2/8",
            "224.0.0.1/24",
            "fe80::1/64",
        ] {
            assert_eq!(check(text, "", ""), Err(Invalid::Address), "{text}");
        }
        let host = "192.168.1.10/24";
        for (gateway, invalid) in [
            ("192.168.2.1", Invalid::GatewayOutside),
            ("192.168.1.10", Invalid::Gateway),
            ("192.168.1.255", Invalid::Gateway),
            ("192.168.1.0", Invalid::Gateway),
            ("127.0.0.1", Invalid::Gateway),
            ("router", Invalid::Gateway),
        ] {
            assert_eq!(check(host, gateway, ""), Err(invalid), "{gateway}");
        }
        for server in [
            "255.255.255.255",
            "0.0.0.0",
            "1.1.1.1 8.8.8.8",
            "127.0.0.53",
        ] {
            assert_eq!(
                check(host, "", server),
                Err(Invalid::NameServer),
                "{server}"
            );
        }
    }
}
