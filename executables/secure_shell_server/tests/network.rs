//! Runs the server with a network that comes later, goes away and comes back.

testing_support::instantiate_global_allocator!();

#[allow(dead_code)]
#[path = "../../wasm/tests/support/loopback.rs"]
mod loopback;

use embassy_futures::select::{Either, select};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    mutex::{Mutex, MutexGuard},
};
use secure_shell_server::{PORT, SecureShellExecutable, run};
use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};
use xila::{
    executable::{ExecutableContext, ExecutableTrait, Standard},
    file_system::{AccessFlags, Permissions, StateFlags},
    network::{ADD_IP_ADDRESS, IpCidr, IpCidrAbi, REMOVE_IP_ADDRESS, SET_STATE},
    task::{self, Manager, TaskIdentifier, signal::Signal},
    virtual_file_system::File,
};

const HOST_KEY_PATH: &str = "/configuration/system/owner-secure_shell_host_key";
const OTHER_HOST: [u8; 4] = [10, 0, 0, 1];
const REFUSES: &str = "enabled, but it accepts no connection now";
/// More than the time between two tries of the server.
const LONGER_THAN_A_TRY: Duration = Duration::from_secs(3);

/// A process has one server.
static SERVER: Mutex<CriticalSectionRawMutex, ()> = Mutex::new(());

struct Device {
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    server: TaskIdentifier,
    host: [u8; 4],
    _server: MutexGuard<'static, CriticalSectionRawMutex, ()>,
}

/// Start the server as after a start of the device: it is enabled, and the
/// interface is off.
async fn start(host_key: Option<&[u8]>) -> Device {
    let server = SERVER.lock().await;
    let context = testing::initialize(false, true).await.context;
    let task = context.task_manager.get_current_task_identifier().await;
    if let Some(host_key) = host_key {
        let files = context.virtual_file_system;
        File::write_to_path(files, task, HOST_KEY_PATH, host_key)
            .await
            .unwrap();
        let permissions = Permissions::from_octal(0o600).unwrap();
        files
            .set_permissions(task, &HOST_KEY_PATH, permissions)
            .await
            .unwrap();
    }
    loopback::mount(context, task).await;
    let mut device = Device {
        context,
        task,
        server: task,
        host: loopback::HOST,
        _server: server,
    };
    device.set_network(false).await;
    device.command(&["enable"]).await;
    device.server = context
        .task_manager
        .spawn(task, "Secure shell", None, move |task| run(context, task))
        .await
        .unwrap()
        .1;
    Manager::sleep(Duration::from_millis(200)).await;
    device
}

impl Device {
    async fn open_interface(&self) -> File<'static> {
        let files = self.context.virtual_file_system;
        let path = "/devices/network/loopback0";
        let flags = AccessFlags::Write.into();
        File::open(files, self.task, path, flags).await.unwrap()
    }

    async fn set_network(&self, enabled: bool) {
        let mut interface = self.open_interface().await;
        let state = u8::from(enabled);
        interface.control(SET_STATE, &state).await.unwrap();
        let files = self.context.virtual_file_system;
        interface.close(files).await.unwrap();
    }

    /// Replace the address of the interface.
    async fn change_address(&mut self) {
        let mut interface = self.open_interface().await;
        interface.control(REMOVE_IP_ADDRESS, &0).await.unwrap();
        let address = IpCidrAbi::from(IpCidr::new(Ipv4Addr::from(OTHER_HOST).into(), 8));
        interface.control(ADD_IP_ADDRESS, &address).await.unwrap();
        let files = self.context.virtual_file_system;
        interface.close(files).await.unwrap();
        self.host = OTHER_HOST;
    }

    /// Run `secure_shell` and return its output.
    async fn command(&self, arguments: &[&str]) -> String {
        let files = self.context.virtual_file_system;
        let (mut reader, writer) =
            File::create_unnamed_pipe(files, 512, StateFlags::NonBlocking).unwrap();
        let null = |flags: AccessFlags| {
            File::open(files, self.task, "/devices/standard_io/null", flags.into())
        };
        let standard = Standard::new(
            self.context,
            null(AccessFlags::Read).await.unwrap(),
            writer,
            null(AccessFlags::Write).await.unwrap(),
        );
        let arguments = arguments.iter().map(|word| word.to_string()).collect();
        SecureShellExecutable::main(standard, arguments)
            .await
            .unwrap();
        let mut text = [0; 512];
        let count = reader.read(&mut text).await.unwrap_or(0);
        String::from_utf8(text[..count].to_vec()).unwrap()
    }

    /// Whether the server answers a client.
    async fn answers(&self) -> bool {
        let network = self.context.network_manager.unwrap();
        let mut client = network.new_tcp_socket(1024, 1024, None).await.unwrap();
        let exchange = async {
            client.connect(self.host, PORT).await?;
            let mut text = [0; 8];
            let count = client.read(&mut text).await?;
            Ok::<_, xila::io_error::Kind>(text[..count] == *b"SSH-2.0-")
        };
        let answer = select(exchange, Manager::sleep(Duration::from_secs(1))).await;
        client.close_forced().await;
        matches!(answer, Either::First(Ok(true)))
    }

    /// Wait until the server answers a client without a new command.
    async fn wait_for_answer(&self) {
        let start = Instant::now();
        while !self.answers().await {
            assert!(start.elapsed() < Duration::from_secs(10), "no answer");
            Manager::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Stop the server, as a stop of the device does.
    async fn stop(self) {
        let tasks = self.context.task_manager;
        let start = Instant::now();
        tasks.send_signal(self.server, Signal::Termination).unwrap();
        while tasks.get_name(self.server).is_ok() {
            assert!(start.elapsed() < Duration::from_secs(5), "no stop");
            Manager::sleep(Duration::from_millis(10)).await;
        }
    }
}

#[task::test]
async fn a_network_that_comes_later_needs_no_command() {
    let device = start(None).await;
    assert!(device.command(&["status"]).await.contains(REFUSES));
    Manager::sleep(LONGER_THAN_A_TRY).await;
    device.set_network(true).await;
    device.wait_for_answer().await;
    assert!(!device.command(&["status"]).await.contains(REFUSES));
    device.stop().await;
}

#[task::test]
async fn the_server_accepts_clients_after_a_loss_of_the_network() {
    let mut device = start(None).await;
    device.set_network(true).await;
    device.wait_for_answer().await;

    // The sockets that listen stay open, and accept clients at a new address.
    device.set_network(false).await;
    device.change_address().await;
    device.set_network(true).await;
    device.wait_for_answer().await;

    // The server needs new sockets while the network is away.
    device.set_network(false).await;
    device.command(&["renew-host-key"]).await;
    Manager::sleep(LONGER_THAN_A_TRY).await;
    assert!(device.command(&["status"]).await.contains(REFUSES));
    device.set_network(true).await;
    device.wait_for_answer().await;
    device.stop().await;
}

#[task::test]
async fn a_command_and_a_stop_end_the_wait() {
    let device = start(None).await;
    device.command(&["disable"]).await;
    device.set_network(true).await;
    Manager::sleep(LONGER_THAN_A_TRY).await;
    assert!(!device.answers().await);

    device.set_network(false).await;
    device.command(&["enable"]).await;
    Manager::sleep(Duration::from_millis(200)).await;
    assert!(device.command(&["status"]).await.contains(REFUSES));
    device.stop().await;
}

#[task::test]
async fn a_damaged_key_waits_for_a_command() {
    let device = start(Some(b"damaged")).await;
    device.set_network(true).await;
    Manager::sleep(LONGER_THAN_A_TRY).await;
    assert!(!device.answers().await);
    assert!(device.command(&["status"]).await.contains(REFUSES));

    let files = device.context.virtual_file_system;
    files.remove(device.task, &HOST_KEY_PATH).await.unwrap();
    Manager::sleep(LONGER_THAN_A_TRY).await;
    assert!(!device.answers().await);
    device.command(&["enable"]).await;
    device.wait_for_answer().await;
    device.stop().await;
}
