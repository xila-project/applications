//! A loopback network interface for the tests that connect a client and a server.

use xila::{
    executable::ExecutableContext,
    file_system::AccessFlags,
    network::{ADD_IP_ADDRESS, IpCidr, IpCidrAbi, TcpSocket, create_loopback_device},
    task::TaskIdentifier,
    virtual_file_system::File,
};

pub const HOST: [u8; 4] = [127, 0, 0, 1];

/// Mounts the interface with the address [`HOST`].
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
    let address = IpCidrAbi::from(IpCidr::new(core::net::Ipv4Addr::from(HOST).into(), 8));
    interface.control(ADD_IP_ADDRESS, &address).await.unwrap();
    interface.close(context.virtual_file_system).await.unwrap();
}

pub async fn listen(context: &'static ExecutableContext, port: u16) -> TcpSocket {
    let network = context.network_manager.unwrap();
    let socket = network.new_tcp_socket(2048, 2048, None).await.unwrap();
    socket
        .with_mutable(|socket| socket.listen(port).unwrap())
        .await;
    socket
}
