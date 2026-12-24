//! A scripted MQTT 3.1.1 broker on the loopback interface. The shell tests use
//! it too. It works with bytes of the specification, not with a client library.

extern crate alloc;

use alloc::{vec, vec::Vec};
use xila::{
    executable::ExecutableContext,
    file_system::AccessFlags,
    network::{
        ADD_IP_ADDRESS, IpCidr, IpCidrAbi, Port, TcpSocket, create_loopback_device,
        mqtt::{Configuration, MqttClientDevice},
    },
    task::TaskIdentifier,
    virtual_file_system::File,
};

const HOST: [u8; 4] = [127, 0, 0, 1];
/// The type and flags of a publication with quality 0, and its retain flag.
pub const PUBLISH: u8 = 0x30;
pub const RETAIN: u8 = 0x01;
pub const DISCONNECT: [u8; 2] = [0xe0, 0];

/// Mounts a loopback interface and the MQTT client device.
pub async fn mount(context: &'static ExecutableContext, task: TaskIdentifier) {
    let network = context.network_manager.unwrap();
    let (packets, controller) = create_loopback_device();
    network
        .mount_interface(task, "loopback0", packets, controller, None)
        .await
        .unwrap();
    let mut interface = File::open(
        context.virtual_file_system,
        task,
        "/devices/network/loopback0",
        AccessFlags::Write.into(),
    )
    .await
    .unwrap();
    let address = IpCidrAbi::from(IpCidr::new_ipv4(HOST, 8));
    interface.control(ADD_IP_ADDRESS, &address).await.unwrap();
    interface.close(context.virtual_file_system).await.unwrap();
    let device = MqttClientDevice::new(network, context.task_manager, Configuration::DEFAULT);
    context
        .virtual_file_system
        .mount_character_device(task, "/devices/network/mqtt_client", device)
        .await
        .unwrap();
}

pub struct Broker(TcpSocket);

impl Broker {
    pub async fn listen(context: &'static ExecutableContext, port: u16) -> Self {
        let network = context.network_manager.unwrap();
        let socket = network.new_tcp_socket(2048, 2048, None).await.unwrap();
        socket
            .with_mutable(|socket| socket.listen(port).unwrap())
            .await;
        Self(socket)
    }

    /// Accepts one client. Returns its connect packet.
    pub async fn accept(&mut self, port: u16) -> Vec<u8> {
        let port = Port::from_inner(port);
        self.0.accept(Some(HOST), port).await.unwrap();
        let connect = self.packet().await;
        assert_eq!(connect[0], 0x10);
        connect
    }

    pub async fn send(&mut self, bytes: &[u8]) {
        let mut sent = 0;
        while sent < bytes.len() {
            sent += self.0.write(&bytes[sent..]).await.unwrap();
        }
    }

    /// Accepts one client and its session.
    pub async fn accept_session(&mut self, port: u16) -> Vec<u8> {
        let connect = self.accept(port).await;
        self.send(&[0x20, 2, 0, 0]).await;
        connect
    }

    /// Answers a subscription. Returns its filter and its quality.
    pub async fn accept_subscription(&mut self) -> (Vec<u8>, u8) {
        let packet = self.packet().await;
        assert_eq!(packet[0], 0x82);
        let (&quality, body) = packet[body_start(&packet)..].split_last().unwrap();
        self.send(&[0x90, 3, body[0], body[1], quality]).await;
        (body[4..].to_vec(), quality)
    }

    /// Reads one control packet with its fixed header.
    pub async fn packet(&mut self) -> Vec<u8> {
        let mut packet = vec![0; 2];
        self.read_exact(&mut packet).await;
        while packet[packet.len() - 1] & 0x80 != 0 {
            let mut byte = [0];
            self.read_exact(&mut byte).await;
            packet.push(byte[0]);
        }
        let start = packet.len();
        let length = packet[1..]
            .iter()
            .rev()
            .fold(0, |length, byte| length << 7 | usize::from(byte & 0x7f));
        packet.resize(start + length, 0);
        self.read_exact(&mut packet[start..]).await;
        packet
    }

    async fn read_exact(&mut self, buffer: &mut [u8]) {
        let mut filled = 0;
        while filled < buffer.len() {
            let count = self.0.read(&mut buffer[filled..]).await.unwrap();
            assert_ne!(count, 0, "the client closed the connection");
            filled += count;
        }
    }

    pub async fn close(mut self) {
        self.0.close_forced().await;
    }
}

/// The position after the fixed header.
fn body_start(packet: &[u8]) -> usize {
    2 + packet[1..]
        .iter()
        .take_while(|byte| **byte & 0x80 != 0)
        .count()
}

/// The bytes of a publication with quality 0.
pub fn publication(flags: u8, topic: &str, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![PUBLISH | flags];
    let mut length = 2 + topic.len() + payload.len();
    while length > 0x7f {
        packet.push(length as u8 | 0x80);
        length >>= 7;
    }
    packet.push(length as u8);
    packet.extend_from_slice(&(topic.len() as u16).to_be_bytes());
    packet.extend_from_slice(topic.as_bytes());
    packet.extend_from_slice(payload);
    packet
}
