//! `wifi scan | connect NAME | status | forget NAME`: set up Wi-Fi from the
//! Shell on a board without a screen. Built with the `wifi-command` feature.
//!
//! The command drives the bounded control commands of the Wi-Fi interface in
//! `/devices/network` (Core decision record 0028). It stores nothing itself:
//! a driver that keeps the connection profile (the Espressif driver writes
//! `/configuration/system/wifi.json`, owner root, mode 600) saves it after a
//! connection succeeds. `connect` and `forget` change the system network, so
//! run them in a root shell. Open it with
//! `sudo /applications/executables/command_line_shell`. `scan` and `status`
//! use the device permissions.
//!
//! `connect` reads the password from standard input with terminal echo off.
//! It never takes the password from an argument, because arguments appear in
//! history and in task listings.

use alloc::string::String;
use core::{fmt, fmt::Write, time::Duration};
use device::wifi::{
    CONNECT_WIFI_CLIENT, DISCONNECT_WIFI_CLIENT, GET_WIFI_CAPABILITIES, GET_WIFI_CONNECTION_INFO,
    GET_WIFI_CONNECTION_STATE, GET_WIFI_LAST_CONNECTION_ERROR, GET_WIFI_RADIO_STATE,
    GET_WIFI_SCAN_RESULT, GET_WIFI_SCAN_RESULT_COUNT, GET_WIFI_SCAN_STATE, SET_WIFI_RADIO_STATE,
    START_WIFI_SCAN, WifiAccessPoint, WifiAuthentication, WifiCapabilities,
    WifiClientConfiguration, WifiConnectionErrorKind, WifiConnectionState, WifiRadioState,
    WifiScanConfiguration, WifiScanPhase, WifiScanResultRequest, WifiSsid,
};
use getargs_derive::GetArgs;
use xila::{
    file_system::{
        AccessFlags, Path,
        character_device::{GET_TERMINAL_ATTRIBUTES, IS_A_TERMINAL, SET_TERMINAL_ATTRIBUTES},
    },
    internationalization::t,
    io_error::Kind,
    users::UserIdentifier,
    virtual_file_system::{Directory, File},
};

use super::{CommandContext, STOPPED_STATUS, StopRequest, UserCommand};
use crate::{
    Error,
    sudo::{Password, PasswordReadError, read_hidden_line},
};

/// Where the Espressif driver keeps the saved network, as a JSON object.
const PROFILE_PATH: &str = "/configuration/system/wifi.json";
/// Largest profile file that the Espressif driver accepts.
const PROFILE_CAPACITY: usize = 512;
const MAXIMUM_PASSWORD_BYTES: usize = 64;
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Active scans take a few seconds on a radio that scans every channel.
const SCAN_TIMEOUT: Duration = Duration::from_secs(30);
/// Association, authentication and the first lease take a few seconds.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(45);
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The pauses between the readings of the state of the radio.
///
/// They end the command after a time limit or after a stop request. The shell
/// does not drop this command, because a drop during the password input would
/// leave the terminal echo off.
///
/// The controller has no command that cancels a scan or a connection attempt.
/// It completes an operation that it accepted, also after the command stops.
/// Thus a stopped `connect` can still join the network and save it.
struct Pauses {
    stop: StopRequest,
    left: u32,
}

impl Pauses {
    fn new(stop: StopRequest, limit: Duration) -> Self {
        Self {
            stop,
            left: limit.as_millis() as u32 / POLL_INTERVAL.as_millis() as u32,
        }
    }

    async fn next(&mut self) -> Result<(), WifiError> {
        if self.left == 0 {
            return Err(WifiError::Timeout);
        }
        self.left -= 1;
        xila::task::sleep(POLL_INTERVAL).await;
        if self.stop.requested() {
            return Err(WifiError::Control(Kind::Interrupted));
        }
        Ok(())
    }
}

pub struct WifiCommand;

#[derive(GetArgs)]
#[command(
    name = "wifi",
    about = "Set up Wi-Fi. ACTION is scan (list the networks in range), status (show the connection), connect (join the network NAME and save it) or forget (remove the saved network NAME). connect reads the password from standard input with echo off. For connect and forget, open a root shell with sudo /applications/executables/command_line_shell."
)]
pub(super) struct WifiArguments<'a> {
    action: &'a str,
    /// The network name, for connect and forget.
    #[arg(default_value = "")]
    name: &'a str,
}

/// Why a `wifi` action failed.
#[derive(Debug, Clone)]
pub enum WifiError {
    /// The action is not scan, status, connect or forget, or it lacks a name.
    Usage,
    /// No network interface answers the Wi-Fi control commands.
    NoInterface,
    /// `connect` and `forget` change the system network.
    NotRoot,
    /// The name is empty or longer than 32 bytes.
    InvalidName,
    /// The password does not fit the security of the network.
    InvalidPassword,
    /// The security of the network is not available on this radio.
    UnsupportedSecurity,
    /// The controller did not finish in time.
    Timeout,
    ScanFailed,
    ConnectionFailed {
        name: String,
        reason: WifiConnectionErrorKind,
    },
    /// The saved network is another one, or no network is saved.
    NotSaved(String),
    /// The password line is longer than the longest password.
    PasswordTooLong,
    /// Standard input supports terminal attributes but echo stays on.
    EchoNotSuppressed(Kind),
    Control(Kind),
}

impl fmt::Display for WifiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WifiError::Usage => write!(formatter, "{}", t!("wifi.errors.usage")),
            WifiError::NoInterface => write!(formatter, "{}", t!("wifi.errors.no_interface")),
            WifiError::NotRoot => write!(formatter, "{}", t!("wifi.errors.not_root")),
            WifiError::InvalidName => write!(formatter, "{}", t!("wifi.errors.invalid_name")),
            WifiError::InvalidPassword => {
                write!(formatter, "{}", t!("wifi.errors.invalid_password"))
            }
            WifiError::UnsupportedSecurity => {
                write!(formatter, "{}", t!("wifi.errors.unsupported_security"))
            }
            WifiError::Timeout => write!(formatter, "{}", t!("wifi.errors.timeout")),
            WifiError::ScanFailed => write!(formatter, "{}", t!("wifi.errors.scan_failed")),
            WifiError::ConnectionFailed { name, reason } => write!(
                formatter,
                "{}",
                t!(
                    "wifi.errors.connection_failed",
                    arg0 = name.as_str(),
                    arg1 = reason_label(*reason)
                )
            ),
            WifiError::NotSaved(name) => {
                write!(
                    formatter,
                    "{}",
                    t!("wifi.errors.not_saved", arg0 = name.as_str())
                )
            }
            WifiError::PasswordTooLong => {
                write!(formatter, "{}", t!("wifi.errors.password_too_long"))
            }
            WifiError::EchoNotSuppressed(error) => {
                write!(
                    formatter,
                    "{}",
                    t!("wifi.errors.echo_not_suppressed", arg0 = error)
                )
            }
            WifiError::Control(error) => {
                write!(formatter, "{}", t!("wifi.errors.control", arg0 = error))
            }
        }
    }
}

/// A failed write to standard output is an input/output failure.
impl From<Error<'_>> for WifiError {
    fn from(_: Error<'_>) -> Self {
        WifiError::Control(Kind::InputOutput)
    }
}

impl From<Kind> for WifiError {
    fn from(error: Kind) -> Self {
        WifiError::Control(error)
    }
}

fn reason_label(reason: WifiConnectionErrorKind) -> &'static str {
    match reason {
        WifiConnectionErrorKind::AUTHENTICATION => t!("wifi.reasons.authentication"),
        WifiConnectionErrorKind::ACCESS_POINT_NOT_FOUND => t!("wifi.reasons.not_found"),
        WifiConnectionErrorKind::ASSOCIATION => t!("wifi.reasons.association"),
        WifiConnectionErrorKind::TIMEOUT => t!("wifi.reasons.timeout"),
        WifiConnectionErrorKind::UNSUPPORTED_CONFIGURATION => t!("wifi.reasons.unsupported"),
        WifiConnectionErrorKind::RADIO => t!("wifi.reasons.radio"),
        _ => t!("wifi.reasons.driver"),
    }
}

fn security_label(authentication: WifiAuthentication) -> &'static str {
    match authentication {
        WifiAuthentication::OPEN => t!("wifi.security.open"),
        WifiAuthentication::WPA2_PERSONAL => "WPA2",
        WifiAuthentication::WPA3_PERSONAL => "WPA3",
        WifiAuthentication::WPA2_WPA3_PERSONAL => "WPA2/WPA3",
        _ => t!("wifi.security.unsupported"),
    }
}

/// Write a network name with every byte outside printable ASCII as `\xNN`, so
/// that a name cannot break a line or move the cursor of the terminal.
fn write_name(output: &mut String, ssid: &WifiSsid) {
    for &byte in ssid.as_bytes().unwrap_or_default() {
        if (32..=126).contains(&byte) {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "\\x{byte:02X}");
        }
    }
}

impl UserCommand for WifiCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        _paths: &str,
    ) -> crate::Result<(), Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext,
    {
        let arguments = WifiArguments::parse(options)?;
        let stop = context.stop_request();
        let result = run(context, arguments.action, arguments.name).await;
        // A stop request ends the command without a message.
        if result.is_err() && stop.requested() {
            return Err(Error::ExitStatus(STOPPED_STATUS));
        }
        result.map_err(Error::Wifi)
    }
}

async fn run<C: CommandContext>(
    context: &mut C,
    action: &str,
    name: &str,
) -> Result<(), WifiError> {
    match (action, name.is_empty()) {
        ("scan" | "status", true) => {}
        ("connect" | "forget", false) => require_root(context)?,
        _ => return Err(WifiError::Usage),
    }
    let mut interface = open_interface(context, action != "status").await?;
    let result = match action {
        "scan" => scan(context, &mut interface).await,
        "status" => status(context, &mut interface).await,
        "connect" => connect(context, &mut interface, name).await,
        _ => forget(context, &mut interface, name).await,
    };
    let closed = interface
        .close(context.executable_context().virtual_file_system)
        .await;
    result?;
    closed.map_err(WifiError::Control)
}

fn require_root<C: CommandContext>(context: &C) -> Result<(), WifiError> {
    let executable = context.executable_context();
    match executable.task_manager.get_user(context.task_id()) {
        Ok(user) if user == UserIdentifier::ROOT => Ok(()),
        _ => Err(WifiError::NotRoot),
    }
}

/// Open the first interface that answers the Wi-Fi control commands.
async fn open_interface<C: CommandContext>(
    context: &C,
    writable: bool,
) -> Result<File<'static>, WifiError> {
    let executable = context.executable_context();
    let virtual_file_system = executable.virtual_file_system;
    let task = context.task_id();
    let mut directory = Directory::open(virtual_file_system, task, Path::NETWORK_DEVICES)
        .await
        .map_err(WifiError::Control)?;
    while let Some(entry) = directory.read().await.map_err(WifiError::Control)? {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        let Some(path) = Path::NETWORK_DEVICES.join(entry.name.as_str()) else {
            continue;
        };
        let Ok(mut file) =
            File::open(virtual_file_system, task, &path, AccessFlags::Read.into()).await
        else {
            continue;
        };
        if file.control(GET_WIFI_CAPABILITIES, &()).await.is_ok() {
            if !writable {
                return Ok(file);
            }
            file.close(virtual_file_system).await?;
            return File::open(
                virtual_file_system,
                task,
                &path,
                AccessFlags::READ_WRITE.into(),
            )
            .await
            .map_err(WifiError::Control);
        }
        let _ = file.close(virtual_file_system).await;
    }
    Err(WifiError::NoInterface)
}

async fn turn_radio_on(interface: &mut File<'_>, stop: StopRequest) -> Result<(), WifiError> {
    if interface.control(GET_WIFI_RADIO_STATE, &()).await? != WifiRadioState::ON {
        interface
            .control(SET_WIFI_RADIO_STATE, &WifiRadioState::ON)
            .await?;
        let mut pauses = Pauses::new(stop, SCAN_TIMEOUT);
        while interface.control(GET_WIFI_RADIO_STATE, &()).await? != WifiRadioState::ON {
            pauses.next().await?;
        }
    }
    Ok(())
}

async fn access_point(
    interface: &mut File<'_>,
    generation: u32,
    index: u16,
) -> Result<WifiAccessPoint, WifiError> {
    Ok(interface
        .control(
            GET_WIFI_SCAN_RESULT,
            &WifiScanResultRequest {
                generation,
                index,
                reserved: [0; 2],
            },
        )
        .await?)
}

async fn scan<C: CommandContext>(
    context: &mut C,
    interface: &mut File<'_>,
) -> Result<(), WifiError> {
    let stop = context.stop_request();
    turn_radio_on(interface, stop).await?;
    interface
        .control(START_WIFI_SCAN, &WifiScanConfiguration::default())
        .await?;
    wait_for_scan(interface, stop).await?;
    let count = interface.control(GET_WIFI_SCAN_RESULT_COUNT, &()).await?;
    let mut output = String::new();
    if count.count == 0 {
        context
            .write_out_fmt(format_args!("{}\n", t!("wifi.no_networks")))
            .await?;
    }
    for index in 0..count.count {
        let access_point = access_point(interface, count.generation, index).await?;
        let _ = write!(
            output,
            "{:>5} dBm  {} {:>3}  {:<9}  ",
            access_point.rssi,
            t!("wifi.channel"),
            access_point.channel,
            security_label(access_point.authentication),
        );
        write_name(&mut output, &access_point.ssid);
        output.push('\n');
        context.write_out(output.as_bytes()).await?;
        output.clear();
    }
    Ok(())
}

async fn wait_for_scan(interface: &mut File<'_>, stop: StopRequest) -> Result<(), WifiError> {
    let mut pauses = Pauses::new(stop, SCAN_TIMEOUT);
    loop {
        match interface.control(GET_WIFI_SCAN_STATE, &()).await?.phase {
            WifiScanPhase::COMPLETED => return Ok(()),
            WifiScanPhase::FAILED => return Err(WifiError::ScanFailed),
            _ => {}
        }
        pauses.next().await?;
    }
}

async fn status<C: CommandContext>(
    context: &mut C,
    interface: &mut File<'_>,
) -> Result<(), WifiError> {
    let radio = interface.control(GET_WIFI_RADIO_STATE, &()).await?;
    let connection = interface.control(GET_WIFI_CONNECTION_STATE, &()).await?;
    let mut output = String::new();
    if radio != WifiRadioState::ON {
        let _ = writeln!(output, "{}", t!("wifi.status.radio_off"));
    } else if connection == WifiConnectionState::CONNECTED {
        let information = interface.control(GET_WIFI_CONNECTION_INFO, &()).await?;
        let mut name = String::new();
        write_name(&mut name, &information.ssid);
        let _ = writeln!(output, "{}", t!("wifi.connected", arg0 = name.as_str()));
        let _ = writeln!(
            output,
            "{} dBm, {} {}, {}",
            information.rssi,
            t!("wifi.channel"),
            information.channel,
            security_label(information.authentication)
        );
    } else if connection == WifiConnectionState::CONNECTING {
        let _ = writeln!(output, "{}", t!("wifi.status.connecting"));
    } else if connection == WifiConnectionState::DISCONNECTING {
        let _ = writeln!(output, "{}", t!("wifi.status.disconnecting"));
    } else {
        let _ = writeln!(output, "{}", t!("wifi.status.disconnected"));
        let error = interface
            .control(GET_WIFI_LAST_CONNECTION_ERROR, &())
            .await?;
        if error != WifiConnectionErrorKind::NONE {
            let _ = writeln!(
                output,
                "{}",
                t!("wifi.status.last_error", arg0 = reason_label(error))
            );
        }
    }
    context.write_out(output.as_bytes()).await?;
    Ok(())
}

/// The security that `connect` asks for on this radio. A WPA2/WPA3 network
/// also accepts WPA2.
fn requested_authentication(
    authentication: WifiAuthentication,
    capabilities: &WifiCapabilities,
) -> WifiAuthentication {
    if authentication == WifiAuthentication::WPA2_WPA3_PERSONAL
        && !capabilities.supports(authentication)
    {
        WifiAuthentication::WPA2_PERSONAL
    } else {
        authentication
    }
}

/// The access point of the latest scan that `connect` joins for this name.
///
/// A secured access point comes first, also when the radio does not support it:
/// a name that the scan shows as secured never connects as open. A supported
/// access point comes next, then the strongest one.
async fn find_access_point(
    interface: &mut File<'_>,
    name: &str,
    capabilities: &WifiCapabilities,
) -> Result<Option<WifiAccessPoint>, WifiError> {
    let count = interface.control(GET_WIFI_SCAN_RESULT_COUNT, &()).await?;
    // Compare one integer: a tuple comparison costs more flash.
    let rank = |access_point: &WifiAccessPoint| {
        let authentication = access_point.authentication;
        let secured = i16::from(authentication != WifiAuthentication::OPEN);
        let supported = i16::from(
            capabilities.supports(requested_authentication(authentication, capabilities)),
        );
        secured * 1024 + supported * 512 + i16::from(access_point.rssi)
    };
    let mut best: Option<WifiAccessPoint> = None;
    for index in 0..count.count {
        let candidate = access_point(interface, count.generation, index).await?;
        if candidate.ssid.as_bytes().ok() == Some(name.as_bytes())
            && best.is_none_or(|current| rank(&candidate) > rank(&current))
        {
            best = Some(candidate);
        }
    }
    Ok(best)
}

async fn connect<C: CommandContext>(
    context: &mut C,
    interface: &mut File<'_>,
    name: &str,
) -> Result<(), WifiError> {
    let ssid = WifiSsid::new(name.as_bytes()).map_err(|_| WifiError::InvalidName)?;
    let mut display_name = String::new();
    write_name(&mut display_name, &ssid);
    let display_name = display_name.as_str();
    let stop = context.stop_request();
    turn_radio_on(interface, stop).await?;
    let capabilities: WifiCapabilities = interface.control(GET_WIFI_CAPABILITIES, &()).await?;
    // The scan of an earlier command or of Settings names the security of the
    // network. A hidden network is not in the results: its security follows
    // from the password.
    let known = find_access_point(interface, name, &capabilities).await?;
    let mut password = Password::with_capacity(MAXIMUM_PASSWORD_BYTES);
    if known.is_none_or(|known| known.authentication != WifiAuthentication::OPEN) {
        read_secret_line(context, &mut password, display_name).await?;
    }
    let authentication = known.map_or_else(
        || {
            if password.as_bytes().is_empty() {
                WifiAuthentication::OPEN
            } else {
                WifiAuthentication::WPA2_PERSONAL
            }
        },
        |known| known.authentication,
    );
    let authentication = requested_authentication(authentication, &capabilities);
    if !capabilities.supports(authentication) {
        return Err(WifiError::UnsupportedSecurity);
    }
    let mut configuration =
        WifiClientConfiguration::new(name.as_bytes(), authentication, password.as_bytes())
            .map_err(|error| match error {
                Kind::Unsupported => WifiError::UnsupportedSecurity,
                _ => WifiError::InvalidPassword,
            })?;
    drop(password);
    if let Some(known) = known {
        configuration.use_bssid = 1;
        configuration.bssid = known.bssid;
        configuration.channel = known.channel;
    }
    if interface.control(GET_WIFI_CONNECTION_STATE, &()).await? != WifiConnectionState::DISCONNECTED
    {
        // The controller accepts a connection only while it is disconnected.
        disconnect(interface, stop).await?;
    }
    // Name the security, so that an open network is never joined unnoticed.
    context
        .write_out_fmt(format_args!(
            "{} ({})\n",
            t!("wifi.connecting_to", arg0 = display_name),
            security_label(authentication)
        ))
        .await?;
    interface
        .control(CONNECT_WIFI_CLIENT, &configuration)
        .await?;
    drop(configuration);
    wait_for_state(interface, CONNECT_TIMEOUT, stop, |state| {
        state == WifiConnectionState::CONNECTED || state == WifiConnectionState::DISCONNECTED
    })
    .await?;
    if interface.control(GET_WIFI_CONNECTION_STATE, &()).await? != WifiConnectionState::CONNECTED {
        let reason = interface
            .control(GET_WIFI_LAST_CONNECTION_ERROR, &())
            .await?;
        return Err(WifiError::ConnectionFailed {
            name: String::from(display_name),
            reason,
        });
    }
    context
        .write_out_fmt(format_args!(
            "{}\n",
            t!("wifi.connected", arg0 = display_name)
        ))
        .await?;
    Ok(())
}

async fn wait_for_state(
    interface: &mut File<'_>,
    timeout: Duration,
    stop: StopRequest,
    done: impl Fn(WifiConnectionState) -> bool,
) -> Result<(), WifiError> {
    let mut pauses = Pauses::new(stop, timeout);
    loop {
        // The state is `CONNECTING` or `DISCONNECTING` from the moment that
        // the request is accepted, so the first reading never misses it.
        if done(interface.control(GET_WIFI_CONNECTION_STATE, &()).await?) {
            return Ok(());
        }
        pauses.next().await?;
    }
}

/// Disconnect, and wait for the disconnection.
///
/// The driver can run another bounded operation, for example a connection
/// retry. While the operation runs, the radio answers that an operation is
/// already in progress, so the command sends the request again until the
/// radio accepts it. `Timeout` means that the radio stayed busy, or that the
/// driver did not report the disconnection in time.
async fn disconnect(interface: &mut File<'_>, stop: StopRequest) -> Result<(), WifiError> {
    let mut pauses = Pauses::new(stop, DISCONNECT_TIMEOUT);
    loop {
        match interface.control(DISCONNECT_WIFI_CLIENT, &()).await {
            Ok(()) => break,
            Err(Kind::AlreadyInProgress) => (),
            Err(error) => return Err(WifiError::Control(error)),
        }
        pauses.next().await?;
    }
    wait_for_state(interface, DISCONNECT_TIMEOUT, stop, |state| {
        state == WifiConnectionState::DISCONNECTED
    })
    .await
}

async fn forget<C: CommandContext>(
    context: &mut C,
    interface: &mut File<'_>,
    name: &str,
) -> Result<(), WifiError> {
    let ssid = WifiSsid::new(name.as_bytes()).map_err(|_| WifiError::InvalidName)?;
    let mut display_name = String::new();
    write_name(&mut display_name, &ssid);
    let executable = context.executable_context();
    let virtual_file_system = executable.virtual_file_system;
    let task = context.task_id();
    // Read one byte at a time so this command never reads the password line.
    let mut file = File::open(
        virtual_file_system,
        task,
        PROFILE_PATH,
        AccessFlags::Read.into(),
    )
    .await
    .map_err(|error| match error {
        Kind::NotFound => WifiError::NotSaved(display_name.clone()),
        error => WifiError::Control(error),
    })?;
    let saved = profile_matches(&mut file, name.as_bytes()).await;
    file.close(virtual_file_system).await?;
    if !saved? {
        return Err(WifiError::NotSaved(display_name));
    }
    // A pending retry of the saved network is invisible in the connection
    // state: the driver reports `DISCONNECTED` between retries, and the radio
    // is busy during each attempt. Always disconnect, so that a pending
    // connection or retry ends. Keep the active connection when it is
    // another network.
    // With the radio off, nothing is pending, and the driver reads the
    // profile file again when the radio starts: only remove the file.
    let radio = interface.control(GET_WIFI_RADIO_STATE, &()).await?;
    let state = interface.control(GET_WIFI_CONNECTION_STATE, &()).await?;
    let skip = radio != WifiRadioState::ON
        || (state == WifiConnectionState::CONNECTED
            && interface
                .control(GET_WIFI_CONNECTION_INFO, &())
                .await
                .is_ok_and(|information| {
                    information.ssid.as_bytes().ok() != Some(name.as_bytes())
                }));
    if !skip {
        disconnect(interface, context.stop_request()).await?;
    }
    // The driver keeps its own in-memory copy of this profile until the
    // radio restarts, and reads this file again at every start.
    // See xila-project/platforms#354.
    virtual_file_system.remove(task, &PROFILE_PATH).await?;
    context
        .write_out_fmt(format_args!(
            "{}\n",
            t!("wifi.forgotten", arg0 = display_name.as_str())
        ))
        .await?;
    Ok(())
}

async fn profile_matches(file: &mut File<'_>, name: &[u8]) -> Result<bool, Kind> {
    #[derive(miniserde::Deserialize)]
    struct Profile {
        ssid: String,
    }
    // The file holds the password, and `Password` erases its bytes when it is
    // dropped, also after a read error.
    let mut contents = Password::with_capacity(PROFILE_CAPACITY);
    let mut byte = [0; 1];
    while file.read(&mut byte).await? != 0 {
        if !contents.push(byte[0]) {
            return Ok(false);
        }
    }
    let profile = contents
        .as_str()
        .and_then(|text| miniserde::json::from_str::<Profile>(text).ok());
    Ok(profile.is_some_and(|profile| profile.ssid.as_bytes() == name))
}

fn is_unsupported(error: Kind) -> bool {
    matches!(error, Kind::Unsupported | Kind::InappropriateIoControl)
}

/// Read one line from standard input with terminal echo off.
///
/// A standard input without terminal attributes (a pipe or a file) is read
/// as it is. Any other failure to turn echo off ends the command before it
/// reads the password. The previous attributes come back whatever the result.
/// End of input or a termination request aborts the connection.
async fn read_secret_line<C: CommandContext>(
    context: &mut C,
    password: &mut Password,
    name: &str,
) -> Result<(), WifiError> {
    let input = context.standard().input();
    let saved = match input.control(GET_TERMINAL_ATTRIBUTES, &()).await {
        Ok(attributes) => Some(attributes),
        Err(error) if is_unsupported(error) => match input.control(IS_A_TERMINAL, &()).await {
            Ok(0) => None,
            Err(probe_error) if is_unsupported(probe_error) => None,
            _ => return Err(WifiError::EchoNotSuppressed(error)),
        },
        Err(error) => return Err(WifiError::EchoNotSuppressed(error)),
    };
    let restore = saved.filter(|attributes| attributes.is_echo_enabled());
    if let Some(attributes) = restore {
        input
            .control(SET_TERMINAL_ATTRIBUTES, &attributes.with_echo(false))
            .await
            .map_err(WifiError::EchoNotSuppressed)?;
    }
    let result = async {
        if saved.is_some() {
            let current = context
                .standard()
                .input()
                .control(GET_TERMINAL_ATTRIBUTES, &())
                .await
                .map_err(WifiError::EchoNotSuppressed)?;
            if current.is_echo_enabled() {
                return Err(WifiError::EchoNotSuppressed(Kind::Unsupported));
            }
        }
        context
            .write_out_fmt(format_args!("{}", t!("wifi.prompts.password", arg0 = name)))
            .await?;
        context.standard().out().flush().await?;
        let task = context.task_id();
        match read_hidden_line(context.standard(), task, password, true).await {
            Ok(()) => Ok(()),
            Err(PasswordReadError::Aborted) => Err(WifiError::Control(Kind::Interrupted)),
            Err(PasswordReadError::TooLong) => Err(WifiError::PasswordTooLong),
            Err(PasswordReadError::Input(error)) => {
                context.stop();
                Err(WifiError::Control(error))
            }
        }
    }
    .await;
    if let Some(attributes) = restore {
        let input = context.standard().input();
        if input
            .control(SET_TERMINAL_ATTRIBUTES, &attributes)
            .await
            .is_err()
            && let Err(error) = input.control(SET_TERMINAL_ATTRIBUTES, &attributes).await
        {
            context.stop();
            return Err(WifiError::Control(error));
        }
    }
    result
}
