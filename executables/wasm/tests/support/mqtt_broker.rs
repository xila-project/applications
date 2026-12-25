//! A scripted MQTT 3.1.1 broker on the loopback interface. The shell tests use
//! it too. It works with bytes of the specification, not with a client library.

extern crate alloc;

use alloc::{vec, vec::Vec};
use loopback::HOST;
use xila::{
    executable::ExecutableContext,
    network::{
        Port, TcpSocket,
        mqtt::{Configuration, MqttClientDevice},
    },
    task::TaskIdentifier,
};

#[path = "loopback.rs"]
pub mod loopback;

/// The type and flags of a publication with quality 0, and its retain flag.
pub const PUBLISH: u8 = 0x30;
pub const RETAIN: u8 = 0x01;
pub const DISCONNECT: [u8; 2] = [0xe0, 0];

/// Mounts a loopback interface and the MQTT client device.
pub async fn mount(context: &'static ExecutableContext, task: TaskIdentifier) {
    loopback::mount(context, task).await;
    let network = context.network_manager.unwrap();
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
        Self(loopback::listen(context, port).await)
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

    /// Refuses a subscription. The device then ends the session.
    pub async fn refuse_subscription(&mut self) {
        let packet = self.packet().await;
        assert_eq!(packet[0], 0x82);
        let start = body_start(&packet);
        self.send(&[0x90, 3, packet[start], packet[start + 1], 0x80])
            .await;
    }

    /// Reads a publication with a quality above 0. Returns its packet
    /// identifier, and the same publication with quality 0.
    pub async fn unconfirmed_publication(&mut self) -> ([u8; 2], Vec<u8>) {
        let (quality, identifier, publication) = self.publication().await;
        assert_ne!(quality, 0, "{publication:?}");
        (identifier, publication)
    }

    /// Returns the quality, the packet identifier and the publication.
    async fn publication(&mut self) -> (u8, [u8; 2], Vec<u8>) {
        let packet = self.packet().await;
        let quality = match packet[0] & !RETAIN {
            PUBLISH => return (0, [0; 2], packet),
            0x32 => 1,
            0x34 => 2,
            _ => panic!("not a new publication: {packet:?}"),
        };
        let body = &packet[body_start(&packet)..];
        let length = usize::from(u16::from_be_bytes([body[0], body[1]]));
        let (topic, rest) = body[2..].split_at(length);
        let topic = core::str::from_utf8(topic).unwrap();
        let answer = publication(packet[0] & RETAIN, topic, &rest[2..]);
        (quality, [rest[0], rest[1]], answer)
    }

    /// Reads a publication of a service. A value has quality 1, and this confirms
    /// it. A retained message has quality 0. Returns the same publication with
    /// quality 0.
    #[allow(dead_code, reason = "the shell tests do not use it")]
    pub async fn confirm_publication(&mut self) -> Vec<u8> {
        let (quality, [high, low], publication) = self.publication().await;
        let is_value = publication[0] & RETAIN == 0;
        assert_eq!(quality, u8::from(is_value), "{publication:?}");
        if is_value {
            self.send(&[0x40, 2, high, low]).await;
        }
        publication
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
        self.end().await;
    }

    /// Ends the connection.
    pub async fn end(&mut self) {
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
