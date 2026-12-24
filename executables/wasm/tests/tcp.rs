//! Runs a guest with the TCP client of the guest API against a server on the
//! loopback interface, through the TCP client device of Core.
#![cfg(all(
    feature = "engine_wasmi",
    not(feature = "memory_64"),
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

#[path = "support/loopback.rs"]
mod loopback;
#[path = "support/network_guest.rs"]
mod network_guest;

use core::time::Duration;
use xila::{
    executable::{ExecutableContext, Standard},
    network::{Port, TcpSocket, tcp_client::TcpClientDevice},
    task::{self, TaskIdentifier},
};

testing_support::instantiate_global_allocator!();

async fn prepare() -> (Standard<'static>, TaskIdentifier) {
    let (standard, task) = network_guest::prepare("xila-wasm-tcp-guest").await;
    let context = standard.context;
    loopback::mount(context, task).await;
    TcpClientDevice::new(context.network_manager.unwrap(), context.task_manager)
        .mount(context.virtual_file_system, task)
        .await
        .unwrap();
    (standard, task)
}

/// Runs a scenario of the guest with the server side.
async fn run(
    scenario: &str,
    port: u16,
    server: impl AsyncFnOnce(&'static ExecutableContext, TcpSocket),
) {
    let (standard, _) = prepare().await;
    let context = standard.context;
    let listener = loopback::listen(context, port).await;
    let arguments = [scenario, &port.to_string()];
    let status = network_guest::run(standard, &arguments, server(context, listener)).await;
    assert_eq!(status, 0);
}

async fn accept(listener: &mut TcpSocket, port: u16) {
    listener
        .accept(Some(loopback::HOST), Port::from_inner(port))
        .await
        .unwrap();
}

async fn send(server: &mut TcpSocket, bytes: &[u8]) {
    let mut sent = 0;
    while sent < bytes.len() {
        sent += server.write(&bytes[sent..]).await.unwrap();
    }
}

#[task::test]
async fn a_guest_exchanges_more_bytes_than_a_socket_holds() {
    const PORT: u16 = 51311;
    run("exchange", PORT, async |_, mut server| {
        accept(&mut server, PORT).await;
        let mut request = Vec::new();
        let mut buffer = [0; 512];
        while request.len() < 5000 {
            let count = server.read(&mut buffer).await.unwrap();
            assert_ne!(count, 0, "the guest closed the connection");
            request.extend_from_slice(&buffer[..count]);
        }
        send(&mut server, &request).await;
        // The guest closes its side when it drops the client.
        assert_eq!(server.read(&mut buffer).await, Ok(0));
        server.close().await;
    })
    .await;
}

#[task::test]
async fn a_guest_sees_a_refused_connection_and_invalid_parameters() {
    let (standard, _) = prepare().await;
    let status = network_guest::run(standard, &["refused", "51312"], async {}).await;
    assert_eq!(status, 0);
}

#[task::test]
async fn a_guest_sees_a_closed_and_a_reset_connection() {
    const PORT: u16 = 51313;
    run("ended", PORT, async |context, mut server| {
        let mut second = loopback::listen(context, PORT + 1).await;
        accept(&mut server, PORT).await;
        send(&mut server, b"last").await;
        server.close().await;
        accept(&mut second, PORT + 1).await;
        second.close_forced().await;
    })
    .await;
}

#[task::test]
async fn a_slow_server_cannot_extend_the_deadline() {
    const PORT: u16 = 51315;
    run("silent", PORT, async |_, mut server| {
        accept(&mut server, PORT).await;
        // The guest writes after its deadline. Until then, a byte always arrives in time.
        while !server.can_read().await {
            send(&mut server, b"x").await;
            task::sleep(Duration::from_millis(10)).await;
        }
        let mut buffer = [0; 4];
        assert_eq!(server.read(&mut buffer).await, Ok(4));
        assert_eq!(&buffer, b"stop");
        server.close_forced().await;
    })
    .await;
}

#[task::test]
async fn a_guest_sees_the_time_limit_of_the_connection() {
    let (standard, _) = prepare().await;
    let status = network_guest::run(standard, &["unanswered", "51316"], async {}).await;
    assert_eq!(status, 0);
}

#[task::test]
async fn a_guest_without_a_right_on_the_device_sees_it() {
    let (standard, task) = prepare().await;
    let context = standard.context;
    let administrator = context.users_manager.get_user_identifier("administrator");
    let administrator = administrator.unwrap();
    context.task_manager.set_user(task, administrator).unwrap();
    let status = network_guest::run(standard, &["denied", "51317"], async {}).await;
    assert_eq!(status, 0);
}
