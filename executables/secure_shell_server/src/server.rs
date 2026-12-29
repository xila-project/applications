//! The listener, the connections and the settings.

use alloc::{boxed::Box, rc::Rc, vec::Vec};
use core::{cell::RefCell, future::pending, hint::black_box, time::Duration};
use embassy_futures::select::{Either, Either3, select, select_array, select3};
use embassy_sync::signal::Signal;
use portable_atomic::{AtomicBool, Ordering};
use sunset_async::sunset::SignKey;
use xila::{
    executable::ExecutableContext,
    file_system::Permissions,
    io_error::{Kind, Result},
    log,
    network::{IpAddress, IpListenEndpoint, Port, TcpSocket},
    task::{Manager, TaskIdentifier},
    virtual_file_system::ItemStatic,
};

use crate::{
    connection::{self, Connections, SLOTS, Server, device_path},
    keys,
    limits::{MAXIMUM_CONNECTIONS, Places},
    settings::{CHANGED, END_SESSIONS, MARKER_PATH, NEW_HOST_KEY, is_marked, wait_for_stop},
};

pub const PORT: u16 = 22;

/// Bytes of a socket for each direction. With a delay of 10 ms in the network, a
/// session sends 21 KB each second and receives 27 KB. A size of 1536 gives about
/// 40 KB, and costs 1 KB more for each socket.
const SOCKET_CAPACITY: usize = 1024;
/// Sockets that wait for a client. Each one costs about 2.5 KB. A handshake
/// occupies its socket for one round trip, or for 10 seconds if the client does
/// not end it, and the other sockets accept clients in this time.
const LISTENERS: usize = 2;
/// A client that is gone ends after this time.
const PEER_LIMIT: Duration = Duration::from_secs(90);
const KEEP_ALIVE: Duration = Duration::from_secs(30);
/// Time for the last bytes of a connection.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);
/// The same time during a stop of the system, which waits 5 seconds for all
/// tasks. A client that lost its network never confirms its last bytes.
const STOP_LIMIT: Duration = Duration::from_millis(500);
/// Time for a finished connection to end before the server refuses a new client.
const FINISH_LIMIT: Duration = Duration::from_millis(200);
/// Time before a new try without a network. No event reports the network, and
/// the task of an interface without a link already wakes each second.
const NETWORK_INTERVAL: Duration = Duration::from_secs(2);

/// Each connection needs one free block of this size until its shell runs.
const FREE_MEMORY: usize = 24 * 1024;

static RUNNING: AtomicBool = AtomicBool::new(false);
/// The server has its listening sockets.
static ACCEPTING: AtomicBool = AtomicBool::new(false);
/// The mark of the one server that uses the slots.
struct Running;

impl Running {
    fn start() -> Result<Self> {
        if RUNNING.swap(true, Ordering::AcqRel) {
            return Err(Kind::AlreadyExists);
        }
        Ok(Self)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::Release);
    }
}

pub(crate) fn is_running() -> bool {
    RUNNING.load(Ordering::Acquire)
}

pub(crate) fn is_accepting() -> bool {
    ACCEPTING.load(Ordering::Acquire)
}

/// Run the server until the calling task gets a stop request.
///
/// A board calls it in a root task of its own after the start of the network.
/// The task opens the devices of the sessions and gives each session the
/// identity of its account. Without the marker of `secure_shell enable`, the
/// task has no socket and waits.
pub async fn run(context: &'static ExecutableContext, task: TaskIdentifier) {
    if let Err(error) = run_until_stop(context, task).await {
        log::error!("SSH: the server stopped: {error}");
    }
}

async fn run_until_stop(context: &'static ExecutableContext, task: TaskIdentifier) -> Result<()> {
    let _running = Running::start()?;
    context.network_manager.ok_or(Kind::NetworkDown)?;
    // On the heap only for its time, as the other steps before the connections.
    Box::pin(mount_slots(context, task)).await?;
    let connections = Rc::new(Connections {
        places: RefCell::new(Places::new()),
        changed: Signal::new(),
    });
    loop {
        while accepts_clients(context, task).await {
            // On the heap: a server that is off does not hold this state.
            if let Err(error) = Box::pin(listen(context, task, &connections)).await {
                // For example a damaged key. Wait for the next command.
                log::error!("SSH: cannot accept connections: {error}");
                break;
            }
        }
        ACCEPTING.store(false, Ordering::Release);
        connections.end(END_SESSIONS.swap(false, Ordering::AcqRel));
        if let Either::First(()) = select(wait_for_stop(context, task), CHANGED.wait()).await {
            break;
        }
    }
    connections.end(true);
    for index in 0..MAXIMUM_CONNECTIONS {
        connections.wait_until_free(index).await;
    }
    Ok(())
}

/// Whether the marker is present and the task has no stop request.
async fn accepts_clients(context: &'static ExecutableContext, task: TaskIdentifier) -> bool {
    !context.task_manager.termination_requested(task) && is_marked(context, task, MARKER_PATH).await
}

/// Accept connections with one host key. Without a network, wait for it: only
/// the host key can cause an error.
async fn listen(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    connections: &Rc<Connections>,
) -> Result<()> {
    NEW_HOST_KEY.store(false, Ordering::Release);
    let key = Box::pin(keys::load_or_make_host_key(context, task)).await?;
    let fingerprint = keys::fingerprint(key.verifying_key().as_bytes());
    let server = Rc::new(Server {
        context,
        task,
        key: SignKey::Ed25519(key),
        connections: connections.clone(),
    });
    let mut listeners: [Option<TcpSocket>; LISTENERS] = [const { None }; LISTENERS];
    let mut was_accepting = None;
    while accepts_clients(context, task).await && !NEW_HOST_KEY.load(Ordering::Acquire) {
        let is_full = connections.places.borrow().is_full();
        for listener in &mut listeners {
            if is_full {
                // Without a listening socket, a new client gets a refusal at once.
                close(listener.take()).await;
            } else if listener.is_none() {
                // Only a network that is down causes an error.
                *listener = Box::pin(open_listener(context)).await.ok();
            }
        }
        let accepting = listeners.iter().all(Option::is_some);
        // One message for each change, and not for each try.
        if !is_full && was_accepting.replace(accepting) != Some(accepting) {
            ACCEPTING.store(accepting, Ordering::Release);
            if accepting {
                log::information!("SSH: port {PORT}, host key {fingerprint}");
            } else {
                log::warning!("SSH: waits for the network");
            }
        }
        let accepted = select_array(listeners.each_mut().map(accept));
        let retry = async {
            if is_full || accepting {
                pending().await
            } else {
                Manager::sleep(NETWORK_INTERVAL).await;
            }
        };
        let changed = select3(CHANGED.wait(), connections.changed.wait(), retry);
        match select3(wait_for_stop(context, task), changed, accepted).await {
            Either3::First(()) | Either3::Second(_) => {}
            Either3::Third((Ok(()), index)) => {
                // The next client gets a refusal while no socket listens.
                let next = Box::pin(open_listener(context)).await;
                if let Some(socket) = core::mem::replace(&mut listeners[index], next.ok()) {
                    admit(&server, socket).await;
                }
            }
            // The client left before the server saw it.
            Either3::Third((Err(Kind::ConnectionReset), _)) => {}
            Either3::Third((Err(_), index)) => close(listeners[index].take()).await,
        }
    }
    for listener in listeners {
        close(listener).await;
    }
    Ok(())
}

async fn accept(listener: &mut Option<TcpSocket>) -> Result<()> {
    match listener {
        Some(socket) => {
            let port = Port::from_inner(PORT);
            socket.accept(None::<IpAddress>, port).await
        }
        None => pending().await,
    }
}

async fn open_listener(context: &'static ExecutableContext) -> Result<TcpSocket> {
    let network = context.network_manager.ok_or(Kind::NetworkDown)?;
    let mut socket = network
        .new_tcp_socket(SOCKET_CAPACITY, SOCKET_CAPACITY, None)
        .await?;
    let endpoint = IpListenEndpoint::new(None, Port::from_inner(PORT));
    if let Err(error) = socket.listen(endpoint).await {
        close(Some(socket)).await;
        return Err(error);
    }
    Ok(socket)
}

/// Close a socket without a session: the client gets a reset.
async fn close(socket: Option<TcpSocket>) {
    if let Some(mut socket) = socket {
        socket.close_forced().await;
    }
}

/// Whether the heap has a free block of `size` bytes for each of `count`
/// connections.
///
/// The buffers of a connection cannot report a full heap: the board restarts.
fn has_free_memory(count: usize, size: usize) -> bool {
    let mut blocks = [const { Vec::<u8>::new() }; MAXIMUM_CONNECTIONS];
    let mut needed = blocks.iter_mut().take(count);
    let result = needed.all(|block| block.try_reserve_exact(size).is_ok());
    // Without it, the compiler can remove the blocks and assume a success.
    black_box(&blocks);
    result
}

/// Serve the client of `socket` in its own task, or refuse it.
async fn admit(server: &Rc<Server>, mut socket: TcpSocket) {
    let context = server.context;
    let connections = &server.connections;
    let now = || context.time_manager.monotonic_now();
    let has_memory = |count| has_free_memory(count, FREE_MEMORY);
    let Ok(Some((address, _))) = socket.get_remote_endpoint().await else {
        return close(Some(socket)).await;
    };
    // `disable` can come between the last check and the client.
    let enabled = is_marked(context, server.task, MARKER_PATH).await;
    let places = &connections.places;
    let index = places.borrow().admit(&address, now(), has_memory);
    let Some(mut index) = index.filter(|_| enabled) else {
        return close(Some(socket)).await;
    };
    let finished = places.borrow().is_finished(index);
    if finished {
        // The client before has not closed its connection. For example a script
        // runs one command after the other.
        let free = connections.wait_until_free(index);
        if let Either::Second(()) = select(free, Manager::sleep(FINISH_LIMIT)).await {
            // For example a program of that client does not stop.
            let other = places.borrow().oldest_unknown();
            let Some(other) = other else {
                return close(Some(socket)).await;
            };
            index = other;
        }
    }
    if !places.borrow().is_free(index) {
        SLOTS[index].end.signal(());
        connections.wait_until_free(index).await;
    }
    log::information!("SSH: connection from {address}");
    SLOTS[index].end.reset();
    let occupied = places
        .borrow_mut()
        .occupy(index, address, now(), has_memory);
    if !occupied {
        log::warning!("SSH: not enough free memory for a connection");
        close(Some(socket)).await;
        return release(server, index);
    }

    let server = server.clone();
    let spawned = context
        .task_manager
        .spawn(
            server.task,
            "Secure shell connection",
            None,
            move |task| async move {
                socket.set_timeout(Some(PEER_LIMIT.into())).await;
                socket.set_keep_alive(Some(KEEP_ALIVE.into())).await;
                connection::serve(&server, task, &socket, &SLOTS[index], index).await;
                let signed_in = server.connections.places.borrow().is_signed_in(index);
                if signed_in {
                    socket.close().await;
                    let stop = async {
                        wait_for_stop(context, task).await;
                        Manager::sleep(STOP_LIMIT).await;
                    };
                    select3(socket.flush(), Manager::sleep(CLOSE_LIMIT), stop).await;
                }
                socket.close_forced().await;
                release(&server, index);
            },
        )
        .await;
    if spawned.is_err() {
        log::warning!("SSH: no task for the connection");
        places.borrow_mut().release(index, now());
    }
}

fn release(server: &Server, index: usize) {
    let now = server.context.time_manager.monotonic_now();
    server.connections.places.borrow_mut().release(index, now);
    server.connections.changed.signal(());
}

/// Mount the devices of the slots for root only.
async fn mount_slots(context: &'static ExecutableContext, task: TaskIdentifier) -> Result<()> {
    let file_system = context.virtual_file_system;
    for (index, slot) in SLOTS.iter().enumerate() {
        let path = device_path(index);
        // The node of an earlier server can remain.
        let _ = file_system.remove(task, &path.as_str()).await;
        file_system
            .mount_static_with_permissions(
                task,
                path.as_str(),
                ItemStatic::CharacterDevice(&slot.device),
                Permissions::from_octal(0o600).ok_or(Kind::InvalidArgument)?,
            )
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_connection_needs_its_block() {
        assert!(has_free_memory(MAXIMUM_CONNECTIONS, FREE_MEMORY));
        // No allocator has a block of this size.
        assert!(has_free_memory(0, isize::MAX as usize));
        assert!(!has_free_memory(1, isize::MAX as usize));
    }
}
