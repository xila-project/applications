//! Tests of the `wifi` command on the deterministic mock Wi-Fi interface.
use super::*;
use crate::execution::{
    tests::{LoginTerminal, LoginTerminalState},
    write_all,
};
use core::{
    task::{Context, Poll},
    time::Duration,
};
use device::wifi::{
    CONNECT_WIFI_CLIENT, GET_WIFI_CAPABILITIES, GET_WIFI_SCAN_RESULT, SET_WIFI_RADIO_STATE,
    START_WIFI_SCAN, WifiAccessPoint, WifiAuthentication, WifiClientConfiguration,
    WifiConnectionErrorKind, WifiPassword, WifiRadioState, WifiScanConfiguration, WifiSsid,
};
use drivers_core::wifi::{
    MockWifiAccessPoint, MockWifiConfiguration, MockWifiController, MockWifiRunner,
};
use xila::{
    file_system::{
        ControlCommand, ControlCommandIdentifier, CreateFlags, DirectBaseOperations,
        DirectCharacterDevice, Flags, MountOperations, Size,
    },
    shared::AnyByLayout,
    task,
    users::UserIdentifier,
};

/// A shell on the mock interface `wlan0`. `input` is the content of standard input.
async fn shell(input: &[u8]) -> Shell {
    shell_with_fixture(input, MockWifiConfiguration::demo()).await
}

async fn shell_with_fixture(input: &[u8], mut fixture: MockWifiConfiguration) -> Shell {
    fixture.scan_latency = Duration::from_millis(10);
    fixture.connect_latency = Duration::from_millis(10);
    shell_with_fixture_timings(input, fixture).await
}

/// The same shell, with the latencies of the fixture as given, so a test can
/// hold the radio busy for a known time.
async fn shell_with_fixture_timings(input: &[u8], fixture: MockWifiConfiguration) -> Shell {
    let (controller, runner) = MockWifiController::new(fixture).unwrap();
    shell_with_controller(input, controller, runner).await
}

/// A radio with the security of the Espressif driver: open and WPA2 only. The
/// mock radio supports every security, so this wrapper changes its answers.
struct Wpa2Radio {
    mock: MockWifiController,
    /// Report the WPA2 access points as WPA2/WPA3 access points. The mock
    /// behind them still accepts WPA2 only, as they do from this radio.
    transition: bool,
}

impl DirectBaseOperations for Wpa2Radio {
    fn read(
        &self,
        context: &mut Context<'_>,
        buffer: &mut [u8],
        position: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        self.mock.read(context, buffer, position)
    }

    fn write(
        &self,
        context: &mut Context<'_>,
        buffer: &[u8],
        position: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        self.mock.write(context, buffer, position)
    }

    fn control(
        &self,
        context: &mut Context<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<xila::io_error::Result<()>> {
        let result = self.mock.control(context, command, input, output);
        if matches!(result, Poll::Ready(Ok(()))) {
            if command == GET_WIFI_CAPABILITIES::IDENTIFIER {
                GET_WIFI_CAPABILITIES::cast_output(output)
                    .unwrap()
                    .authentication_mask = 0b0011;
            } else if self.transition && command == GET_WIFI_SCAN_RESULT::IDENTIFIER {
                let access_point = GET_WIFI_SCAN_RESULT::cast_output(output).unwrap();
                if access_point.authentication == WifiAuthentication::WPA2_PERSONAL {
                    access_point.authentication = WifiAuthentication::WPA2_WPA3_PERSONAL;
                }
            }
        }
        result
    }
}

impl MountOperations for Wpa2Radio {}
impl DirectCharacterDevice for Wpa2Radio {}

/// The shell of [`shell_with_fixture`] on a [`Wpa2Radio`].
async fn shell_with_wpa2_radio(
    input: &[u8],
    mut fixture: MockWifiConfiguration,
    transition: bool,
) -> Shell {
    fixture.scan_latency = Duration::from_millis(10);
    fixture.connect_latency = Duration::from_millis(10);
    let (mock, runner) = MockWifiController::new(fixture).unwrap();
    shell_with_controller(input, Wpa2Radio { mock, transition }, runner).await
}

async fn shell_with_controller(
    input: &[u8],
    controller: impl DirectCharacterDevice + 'static,
    runner: MockWifiRunner,
) -> Shell {
    let mut standard = testing::initialize(false, true).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let (packets, _) = xila::network::create_loopback_device();
    context
        .network_manager
        .unwrap()
        .mount_interface(task, "wlan0", packets, controller, None)
        .await
        .unwrap();
    context
        .task_manager
        .spawn(task, "Wi-Fi test", None, move |_| async move {
            runner.run().await
        })
        .await
        .unwrap();
    let mut file = File::open(
        context.virtual_file_system,
        task,
        "/wifi-input",
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    write_all(&mut file, input).await.unwrap();
    file.close(context.virtual_file_system).await.unwrap();
    standard.standard_in = File::open(
        context.virtual_file_system,
        task,
        "/wifi-input",
        AccessFlags::Read.into(),
    )
    .await
    .unwrap();
    for (field, path) in [
        (&mut standard.standard_out, "/shell-output"),
        (&mut standard.standard_error, "/shell-errors"),
    ] {
        *field = File::open(
            context.virtual_file_system,
            task,
            path,
            Flags::new(
                AccessFlags::READ_WRITE,
                Some(CreateFlags::CREATE_TRUNCATE),
                None,
            ),
        )
        .await
        .unwrap();
    }
    Shell::new(standard).await
}

async fn contents(shell: &Shell, path: &str) -> String {
    let mut output = Vec::new();
    File::read_from_path(
        shell.context.virtual_file_system,
        shell.task,
        path,
        &mut output,
    )
    .await
    .unwrap();
    String::from_utf8(output).unwrap()
}

async fn write_profile(shell: &Shell, bytes: &[u8]) {
    let virtual_file_system = shell.context.virtual_file_system;
    let _ = virtual_file_system
        .create_directory(shell.task, &"/configuration/system")
        .await;
    let mut file = File::open(
        virtual_file_system,
        shell.task,
        PROFILE_PATH,
        Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None),
    )
    .await
    .unwrap();
    write_all(&mut file, bytes).await.unwrap();
    file.close(virtual_file_system).await.unwrap();
}

/// The saved profile path, as the driver writes it.
const PROFILE_PATH: &str = "/configuration/system/wifi.json";

/// A saved profile, as the driver writes it.
const PROFILE: &str =
    r#"{"version":1,"ssid":"Xila demo","authentication":"wpa2_personal","credential":"xila-demo"}"#;

/// Open the test interface directly, to put the mock radio into a state
/// that a shell command did not create.
async fn open_interface(shell: &Shell) -> File<'static> {
    File::open(
        shell.context.virtual_file_system,
        shell.task,
        "/devices/network/wlan0",
        AccessFlags::READ_WRITE.into(),
    )
    .await
    .unwrap()
}

#[task::test]
async fn scan_lists_the_networks_in_range() {
    let mut shell = shell(b"").await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("Xila demo"), "{output}");
    assert!(output.contains("WPA2"), "{output}");
    assert!(output.contains("Xila open"), "{output}");
    assert!(output.contains("-42 dBm"), "{output}");
}

#[task::test]
async fn connect_reads_the_password_from_standard_input() {
    let mut shell = shell(b"xila-demo\n").await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("Connected to Xila demo."), "{output}");
    assert!(output.contains("-42 dBm, channel 6, WPA2"), "{output}");
    // The password goes to the controller only.
    assert!(!output.contains("xila-demo\n"), "{output}");
    assert!(
        !contents(&shell, "/shell-errors")
            .await
            .contains("xila-demo")
    );
}

#[task::test]
async fn connect_fails_with_a_wrong_password() {
    let mut shell = shell(b"wrong-key\n").await;
    assert_ne!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    let errors = contents(&shell, "/shell-errors").await;
    assert!(errors.contains("Cannot connect to Xila demo"), "{errors}");
    assert!(!errors.contains("wrong-key"), "{errors}");
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("Not connected."), "{output}");
    assert!(output.contains("Last error"), "{output}");
}

#[task::test]
async fn connect_to_an_open_network_asks_for_no_password() {
    let mut shell = shell(b"").await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila open'")
            .await
            .unwrap(),
        0
    );
    let output = contents(&shell, "/shell-output").await;
    assert!(!output.contains("Password for"), "{output}");
    assert!(output.contains("Connected to Xila open."), "{output}");
}

#[task::test]
async fn connect_joins_another_network_while_connected() {
    let mut shell = shell(b"xila-demo\n").await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila open'")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("Connected to Xila demo.\n")
    );
}

#[task::test]
async fn forget_removes_the_saved_network_only() {
    let mut shell = shell(b"").await;
    write_profile(&shell, PROFILE.as_bytes()).await;
    assert_ne!(shell.execute_line("wifi forget Other").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("Other is not the saved network.")
    );
    assert_eq!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Removed the saved network Xila demo.")
    );
    assert_ne!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
}

#[task::test]
async fn forget_with_the_radio_off_removes_the_saved_network() {
    // With the radio off, a disconnect request fails. The forget command
    // must not send one, and must still remove the profile.
    let mut shell = shell(b"").await;
    write_profile(&shell, PROFILE.as_bytes()).await;
    let mut interface = open_interface(&shell).await;
    interface
        .control(SET_WIFI_RADIO_STATE, &WifiRadioState::OFF)
        .await
        .unwrap();
    interface
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
    assert_eq!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Removed the saved network Xila demo.")
    );
}

#[task::test]
async fn forget_disconnects_the_network_that_it_removes() {
    let mut shell = shell(b"xila-demo\n").await;
    write_profile(&shell, PROFILE.as_bytes()).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("Not connected.\n")
    );
}

#[task::test]
async fn status_works_with_read_only_device_access() {
    let mut shell = shell(b"xila-demo\n").await;
    for (path, mode) in [
        ("/devices", 0o755),
        ("/devices/network", 0o755),
        ("/devices/network/wlan0", 0o644),
    ] {
        shell
            .context
            .virtual_file_system
            .set_permissions(
                shell.task,
                &path,
                xila::file_system::Permissions::from_octal(mode).unwrap(),
            )
            .await
            .unwrap();
    }
    let user = UserIdentifier::new(1000);
    shell
        .context
        .users_manager
        .add_user(
            user,
            "wifi_reader",
            xila::users::GroupIdentifier::ROOT,
            "/users/wifi_reader",
        )
        .unwrap();
    let task_manager = shell.context.task_manager;
    task_manager.set_user(shell.task, user).unwrap();
    let mut statuses = Vec::new();
    for line in [
        "wifi scan",
        "wifi status",
        "wifi connect 'Xila demo'",
        "wifi forget 'Xila demo'",
    ] {
        statuses.push(shell.execute_line(line).await.unwrap());
    }
    // The output files belong to root: read them as root again.
    task_manager
        .set_user(shell.task, UserIdentifier::ROOT)
        .unwrap();
    let errors = contents(&shell, "/shell-errors").await;
    assert_ne!(statuses[0], 0);
    assert_eq!(statuses[1], 0, "{errors}");
    assert_ne!(statuses[2], 0);
    assert_ne!(statuses[3], 0);
    assert_eq!(
        errors
            .matches("sudo /applications/executables/command_line_shell")
            .count(),
        2
    );
}

#[task::test]
async fn wrong_arguments_print_the_usage() {
    let mut shell = shell(b"").await;
    for line in ["wifi", "wifi scan extra", "wifi connect", "wifi dance"] {
        assert_ne!(shell.execute_line(line).await.unwrap(), 0, "{line}");
    }
    let errors = contents(&shell, "/shell-errors").await;
    assert_eq!(errors.matches("Usage: wifi scan").count(), 4, "{errors}");
    // A password never comes from an argument.
    assert_ne!(shell.execute_line("wifi connect x y").await.unwrap(), 0);
}

#[task::test]
async fn password_end_of_input_aborts_an_unscanned_connection() {
    for input in [b"".as_slice(), b"\x04".as_slice()] {
        let mut shell = shell(input).await;
        assert_ne!(
            shell
                .execute_line("wifi -- connect -fixture")
                .await
                .unwrap(),
            0
        );
        let output = contents(&shell, "/shell-output").await;
        assert!(output.contains("Password for -fixture"));
        assert!(!output.contains("Connecting to"));
    }
}

#[task::test]
async fn password_end_of_transmission_in_a_line_is_ignored() {
    // Control+D in the middle of a line must not abort: the rest of the line
    // would then reach the shell with echo on. The byte is dropped.
    let mut shell = shell(b"xila-\x04demo\n").await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("Connected to Xila demo."), "{output}");
}

#[task::test]
async fn scan_does_not_prefer_a_stronger_open_twin() {
    let mut fixture = MockWifiConfiguration::demo();
    fixture.access_points[1].access_point.ssid = fixture.access_points[0].access_point.ssid;
    fixture.access_points[1].access_point.rssi = -15;
    let mut input = fixture.access_points[0]
        .credential
        .as_bytes()
        .unwrap()
        .to_vec();
    input.push(b'\n');
    let mut shell = shell_with_fixture(&input, fixture).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("-42 dBm, channel 6, WPA2\n")
    );
}

#[task::test]
async fn a_failed_replacement_keeps_the_saved_network() {
    let mut fixture = MockWifiConfiguration::demo();
    fixture.access_points.push(MockWifiAccessPoint {
        access_point: WifiAccessPoint {
            ssid: WifiSsid::new(b"Xila spare").unwrap(),
            bssid: [2, 0, 0, 0, 0, 3],
            channel: 1,
            rssi: -55,
            authentication: WifiAuthentication::WPA2_PERSONAL,
        },
        credential: WifiPassword::new(b"spare-key").unwrap(),
        outcome: WifiConnectionErrorKind::NONE,
    });
    let mut shell = shell_with_fixture(b"xila-demo\nwrong-key\n", fixture).await;
    write_profile(&shell, PROFILE.as_bytes()).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_eq!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    // Replacing the saved network with a wrong password fails.
    assert_ne!(
        shell
            .execute_line("wifi connect 'Xila spare'")
            .await
            .unwrap(),
        0
    );
    let errors = contents(&shell, "/shell-errors").await;
    assert!(errors.contains("Cannot connect to Xila spare"), "{errors}");
    assert!(!errors.contains("wrong-key"), "{errors}");
    // The failed replacement does not change the saved network.
    assert_eq!(contents(&shell, PROFILE_PATH).await, PROFILE);
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    // The mock does not retry: a driver that retries restores the saved
    // network by itself (xila-project/platforms#354).
    assert!(output.contains("Not connected."), "{output}");
    assert!(output.contains("Last error"), "{output}");
    assert_eq!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
}

#[task::test]
async fn forget_ends_a_pending_connection() {
    // While the driver retries a failed connection, the attempt keeps the
    // radio busy and the state is `CONNECTING`. The forget command must wait
    // for the busy radio, end the attempt and remove the profile.
    let mut fixture = MockWifiConfiguration::demo();
    fixture.connect_latency = Duration::from_millis(500);
    let mut shell = shell_with_fixture_timings(b"", fixture).await;
    write_profile(&shell, PROFILE.as_bytes()).await;
    let mut interface = open_interface(&shell).await;
    interface
        .control(
            CONNECT_WIFI_CLIENT,
            &WifiClientConfiguration::new(
                b"Xila demo",
                WifiAuthentication::WPA2_PERSONAL,
                b"xila-demo",
            )
            .unwrap(),
        )
        .await
        .unwrap();
    interface
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
    assert_eq!(
        shell.execute_line("wifi forget 'Xila demo'").await.unwrap(),
        0
    );
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Removed the saved network Xila demo.")
    );
    let mut leftover = Vec::new();
    assert!(
        File::read_from_path(
            shell.context.virtual_file_system,
            shell.task,
            PROFILE_PATH,
            &mut leftover
        )
        .await
        .is_err()
    );
    // The forgotten network does not come back.
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("Not connected.\n")
    );
}

#[task::test]
async fn a_busy_radio_rejects_new_requests_cleanly() {
    // A scan left behind by a command that timed out keeps the radio busy.
    let mut fixture = MockWifiConfiguration::demo();
    fixture.scan_latency = Duration::from_millis(500);
    let mut shell = shell_with_fixture_timings(b"", fixture).await;
    let mut interface = open_interface(&shell).await;
    interface
        .control(START_WIFI_SCAN, &WifiScanConfiguration::default())
        .await
        .unwrap();
    interface
        .close(shell.context.virtual_file_system)
        .await
        .unwrap();
    // Reading the state still works while the radio is busy.
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .ends_with("Not connected.\n")
    );
    // A new scan reports the busy radio instead of hanging or failing
    // without a message.
    assert_ne!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-errors")
            .await
            .contains("Operation already in progress")
    );
    // The radio answers again once the scan is done.
    task::sleep(Duration::from_millis(600)).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert!(
        contents(&shell, "/shell-output")
            .await
            .contains("Xila demo")
    );
}

/// The demonstration fixture with a second, stronger access point that has the
/// name of the WPA2 one.
fn twin_fixture(authentication: WifiAuthentication, credential: &[u8]) -> MockWifiConfiguration {
    let mut fixture = MockWifiConfiguration::demo();
    let mut access_point = fixture.access_points[0].access_point;
    access_point.bssid = [2, 0, 0, 0, 0, 3];
    access_point.rssi = -15;
    access_point.authentication = authentication;
    fixture.access_points.push(MockWifiAccessPoint {
        access_point,
        credential: WifiPassword::new(credential).unwrap(),
        outcome: WifiConnectionErrorKind::NONE,
    });
    fixture
}

#[task::test]
async fn connect_prefers_a_supported_twin() {
    let fixture = twin_fixture(WifiAuthentication::WPA3_PERSONAL, b"xila-demo");
    let mut shell = shell_with_wpa2_radio(b"xila-demo\n", fixture, false).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    let status = shell
        .execute_line("wifi connect 'Xila demo'")
        .await
        .unwrap();
    assert_eq!(status, 0, "{}", contents(&shell, "/shell-errors").await);
    assert_eq!(shell.execute_line("wifi status").await.unwrap(), 0);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.ends_with("-42 dBm, channel 6, WPA2\n"), "{output}");
}

#[task::test]
async fn connect_keeps_an_unsupported_secured_network_over_an_open_twin() {
    let mut fixture = twin_fixture(WifiAuthentication::OPEN, b"");
    fixture.access_points[0].access_point.authentication = WifiAuthentication::WPA3_PERSONAL;
    let mut shell = shell_with_wpa2_radio(b"xila-demo\n", fixture, false).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    assert_ne!(
        shell
            .execute_line("wifi connect 'Xila demo'")
            .await
            .unwrap(),
        0
    );
    let errors = contents(&shell, "/shell-errors").await;
    assert!(errors.contains("does not support the security"), "{errors}");
    let output = contents(&shell, "/shell-output").await;
    assert!(!output.contains("Connecting to"), "{output}");
}

#[task::test]
async fn connect_says_that_a_network_is_open() {
    // The name is in the scan results, or the user submits an empty password
    // for a name that is not there: the results can miss an access point.
    for (input, scan) in [(b"".as_slice(), true), (b"\n".as_slice(), false)] {
        let mut shell = shell(input).await;
        if scan {
            assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
        }
        assert_eq!(
            shell
                .execute_line("wifi connect 'Xila open'")
                .await
                .unwrap(),
            0
        );
        let output = contents(&shell, "/shell-output").await;
        assert!(
            output.contains("Connecting to Xila open... (open)\n"),
            "{output}"
        );
    }
}

#[task::test]
async fn connect_uses_wpa2_on_a_wpa2_wpa3_network_without_wpa3() {
    let fixture = MockWifiConfiguration::demo();
    let mut shell = shell_with_wpa2_radio(b"xila-demo\n", fixture, true).await;
    assert_eq!(shell.execute_line("wifi scan").await.unwrap(), 0);
    let status = shell
        .execute_line("wifi connect 'Xila demo'")
        .await
        .unwrap();
    assert_eq!(status, 0, "{}", contents(&shell, "/shell-errors").await);
    let output = contents(&shell, "/shell-output").await;
    assert!(output.contains("WPA2/WPA3  Xila demo"), "{output}");
    assert!(
        output.contains("Connecting to Xila demo... (WPA2)\n"),
        "{output}"
    );
}

/// An interface whose network stack is busy for the first probe of each set of
/// reads, as when the interface runner holds it. The set then answers.
#[expect(clippy::disallowed_types, reason = "host-only unit test")]
struct BusyInterface {
    probed: core::sync::atomic::AtomicBool,
    hardware_address: xila::io_error::Result<[u8; 6]>,
}

impl Default for BusyInterface {
    fn default() -> Self {
        Self {
            probed: Default::default(),
            hardware_address: Ok([2, 0, 0, 0, 0, 1]),
        }
    }
}

impl xila::file_system::MountOperations for BusyInterface {}
impl xila::file_system::DirectCharacterDevice for BusyInterface {}
impl xila::file_system::DirectBaseOperations for BusyInterface {
    fn read(
        &self,
        _: &mut core::task::Context<'_>,
        _: &mut [u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut core::task::Context<'_>,
        _: &[u8],
        _: xila::file_system::Size,
    ) -> core::task::Poll<xila::io_error::Result<usize>> {
        core::task::Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn control(
        &self,
        context: &mut core::task::Context<'_>,
        command: xila::file_system::ControlCommandIdentifier,
        _: &xila::shared::AnyByLayout,
        output: &mut xila::shared::AnyByLayout,
    ) -> core::task::Poll<xila::io_error::Result<()>> {
        use xila::file_system::ControlCommand;
        use xila::network::*;

        if (command == GET_ROUTE_COUNT::IDENTIFIER || command == GET_IP_ADDRESS_COUNT::IDENTIFIER)
            && !self
                .probed
                .fetch_xor(true, core::sync::atomic::Ordering::Relaxed)
        {
            context.waker().wake_by_ref();
            return core::task::Poll::Pending;
        }
        core::task::Poll::Ready(match command {
            GET_KIND::IDENTIFIER => {
                GET_KIND::cast_output(output).map(|kind| *kind = InterfaceKind::Ethernet as u8)
            }
            IS_LINK_UP::IDENTIFIER => IS_LINK_UP::cast_output(output).map(|up| *up = 1),
            GET_STATE::IDENTIFIER => GET_STATE::cast_output(output).map(|state| *state = 1),
            GET_HARDWARE_ADDRESS::IDENTIFIER => self.hardware_address.and_then(|value| {
                GET_HARDWARE_ADDRESS::cast_output(output).map(|address| *address = value)
            }),
            GET_MAXIMUM_TRANSMISSION_UNIT::IDENTIFIER => {
                GET_MAXIMUM_TRANSMISSION_UNIT::cast_output(output).map(|size| *size = 1500)
            }
            GET_IP_ADDRESS_COUNT::IDENTIFIER => {
                GET_IP_ADDRESS_COUNT::cast_output(output).map(|count| *count = 1)
            }
            GET_IP_ADDRESS::IDENTIFIER => GET_IP_ADDRESS::cast_output(output).map(|address| {
                *address = IpCidr::new(core::net::Ipv4Addr::new(192, 168, 1, 10).into(), 24).into()
            }),
            GET_ROUTE_COUNT::IDENTIFIER => {
                GET_ROUTE_COUNT::cast_output(output).map(|count| *count = 1)
            }
            GET_ROUTE::IDENTIFIER => GET_ROUTE::cast_output(output)
                .map(|route| *route = Route::new_default_ipv4([192, 168, 1, 1]).into()),
            _ => Err(xila::io_error::Kind::Unsupported),
        })
    }
}

#[task::test]
async fn ip_waits_for_a_busy_interface() {
    let mut shell = shell(b"").await;
    shell
        .context
        .virtual_file_system
        .mount_character_device(
            shell.task,
            "/devices/network/busy0",
            BusyInterface::default(),
        )
        .await
        .unwrap();
    for command in ["ip address", "ip route"] {
        let status = shell.execute_line(command).await.unwrap();
        assert_eq!(status, 0, "{}", contents(&shell, "/shell-errors").await);
    }
    let output = contents(&shell, "/shell-output").await;
    assert!(
        output.contains("busy0 [Enabled, Up, MTU: 1500]"),
        "{output}"
    );
    assert!(output.contains("192.168.1.10/24"), "{output}");
    assert!(
        output.contains("0.0.0.0/0 via 192.168.1.1 device busy0"),
        "{output}"
    );
}

#[task::test]
async fn ip_address_shows_an_interface_without_a_hardware_address() {
    use xila::io_error::Kind;

    let mut shell = shell(b"").await;
    for (path, error, succeeds) in [
        ("/devices/network/tun0", Kind::Unsupported, true),
        // Each other error stays an error.
        ("/devices/network/fault0", Kind::InputOutput, false),
    ] {
        let interface = BusyInterface {
            hardware_address: Err(error),
            ..Default::default()
        };
        shell
            .context
            .virtual_file_system
            .mount_character_device(shell.task, path, interface)
            .await
            .unwrap();
        let status = shell.execute_line("ip address").await.unwrap();
        assert_eq!(status == 0, succeeds, "{path}");
        if succeeds {
            let output = contents(&shell, "/shell-output").await;
            let (_, tunnel) = output
                .split_once("tun0 [Enabled, Up, MTU: 1500]\n")
                .unwrap();
            assert!(tunnel.starts_with("   192.168.1.10/24 \n"), "{output}");
        }
    }
}

#[task::test]
async fn ip_skips_unreadable_network_devices() {
    use xila::file_system::Permissions;

    let mut shell = shell(b"").await;
    let files = shell.context.virtual_file_system;
    let tasks = shell.context.task_manager;
    files
        .mount_character_device(
            shell.task,
            "/devices/network/busy0",
            BusyInterface::default(),
        )
        .await
        .unwrap();
    files
        .mount_character_device(
            shell.task,
            "/devices/network/restricted",
            BusyInterface::default(),
        )
        .await
        .unwrap();
    for (path, mode) in [
        ("/devices", 0o755),
        ("/devices/network", 0o755),
        ("/devices/network/wlan0", 0o644),
        ("/devices/network/busy0", 0o644),
        ("/devices/network/restricted", 0o600),
    ] {
        files
            .set_permissions(shell.task, &path, Permissions::from_octal(mode).unwrap())
            .await
            .unwrap();
    }
    let user = UserIdentifier::new(1000);
    shell
        .context
        .users_manager
        .add_user(
            user,
            "network_reader",
            xila::users::GroupIdentifier::ROOT,
            "/users/network_reader",
        )
        .unwrap();
    tasks.set_user(shell.task, user).unwrap();

    for command in ["ip address", "ip route"] {
        let status = shell.execute_line(command).await.unwrap();
        assert_eq!(
            status,
            0,
            "{command}: {}",
            contents(&shell, "/shell-errors").await
        );
    }
    let output = contents(&shell, "/shell-output").await;
    assert!(
        output.contains("busy0 [Enabled, Up, MTU: 1500]"),
        "{output}"
    );
    assert!(output.contains("192.168.1.10/24"), "{output}");
    assert!(
        output.contains("0.0.0.0/0 via 192.168.1.1 device busy0"),
        "{output}"
    );
    assert!(!output.contains("restricted"), "{output}");
    assert_eq!(contents(&shell, "/shell-errors").await, "");

    // Each error other than PermissionDenied at the opening still stops the command.
    tasks.set_user(shell.task, UserIdentifier::ROOT).unwrap();
    files
        .create_directory(shell.task, &"/devices/network/not_a_device")
        .await
        .unwrap();
    tasks.set_user(shell.task, user).unwrap();
    for command in ["ip address", "ip route"] {
        let status = shell.execute_line(command).await.unwrap();
        assert_ne!(status, 0, "{command}");
    }
}

/// Run `command`, ask the shell task to stop, and expect the command to end
/// long before its own timeout and without a message.
async fn assert_stops(shell: &mut Shell, command: &str) {
    use embassy_futures::{
        join::join,
        select::{Either, select},
    };
    use xila::task::signal::Signal;

    let manager = shell.context.task_manager;
    let task = shell.task;
    let stop = async {
        task::Manager::sleep(Duration::from_millis(200)).await;
        manager.send_signal(task, Signal::Termination).unwrap();
    };
    let result = select(
        join(shell.execute_line(command), stop),
        task::Manager::sleep(Duration::from_secs(3)),
    )
    .await;
    assert!(matches!(result, Either::First((Ok(130), ()))), "{command}");
    assert_eq!(contents(shell, "/shell-errors").await, "", "{command}");
}

#[task::test]
async fn a_stop_request_ends_a_wifi_scan() {
    let mut fixture = MockWifiConfiguration::demo();
    fixture.scan_latency = Duration::from_secs(20);
    let mut shell = shell_with_fixture_timings(b"", fixture).await;
    assert_stops(&mut shell, "wifi scan").await;
}

/// The command turns the echo on again, thus the shell must not drop it.
#[task::test]
async fn a_stop_request_during_the_password_input_restores_the_echo() {
    let mut shell = shell(b"").await;
    let terminal = LoginTerminalState::new(b"");
    terminal.set_blocked(true);
    let path = "/devices/password_terminal";
    let file_system = shell.context.virtual_file_system;
    file_system
        .mount_character_device(shell.task, path, LoginTerminal(terminal))
        .await
        .unwrap();
    shell.standard.standard_in =
        File::open(file_system, shell.task, path, AccessFlags::Read.into())
            .await
            .unwrap();
    let echo_during_the_input = async {
        task::Manager::sleep(Duration::from_millis(100)).await;
        terminal.attributes().is_echo_enabled()
    };
    let ((), echo) = embassy_futures::join::join(
        assert_stops(&mut shell, "wifi connect unknown"),
        echo_during_the_input,
    )
    .await;
    assert!(!echo);
    assert!(terminal.attributes().is_echo_enabled());
}

#[task::test]
async fn a_stop_request_ends_a_ping() {
    let mut shell = shell(b"").await;
    let context = shell.context;
    let (packets, controller) = xila::network::create_loopback_device();
    context
        .network_manager
        .unwrap()
        .mount_interface(shell.task, "test0", packets, controller, None)
        .await
        .unwrap();
    let mut interface = File::open(
        context.virtual_file_system,
        shell.task,
        "/devices/network/test0",
        AccessFlags::READ_WRITE.into(),
    )
    .await
    .unwrap();
    let address = xila::network::IpCidr::new(core::net::Ipv4Addr::new(10, 0, 0, 1).into(), 24);
    interface
        .control(xila::network::ADD_IP_ADDRESS, &address.into())
        .await
        .unwrap();
    interface.close(context.virtual_file_system).await.unwrap();
    // No host has this address, so each request waits for its timeout.
    assert_stops(&mut shell, "ping -c 100 -t 60 10.0.0.2").await;
}
