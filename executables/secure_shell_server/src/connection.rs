//! One connection: the sign-in, one shell or command, and the limits.

use alloc::{
    boxed::Box,
    format,
    rc::Rc,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::{
    cell::{Cell, RefCell},
    convert::Infallible,
    future::poll_fn,
    task::Poll,
    time::Duration,
};
use embassy_futures::{
    join::join,
    select::{Either, Either3, select, select3, select5},
};
use embassy_sync::{
    blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex},
    channel::Channel,
    signal::Signal,
};
use embedded_io_async::{ErrorType, Read, Write};
use portable_atomic_util::Arc;
use sunset_async::{
    ProgressHolder, SSHServer,
    sunset::{self, ChanHandle, Error, PubKey, ServEvent, SignKey},
};
use xila::{
    executable::{self, ExecutableContext, Standard},
    log,
    network::TcpSocket,
    task::{EnvironmentVariable, JoinHandle, Manager, TaskIdentifier},
    users::UserIdentifier,
};
use zeroize::Zeroizing;

use crate::{
    keys,
    limits::{
        Allowance, Exhausted, KEY_EXCHANGE_LIMIT, MAXIMUM_CONNECTIONS, Places, REQUEST_LIMIT,
        SIGN_IN_LIMIT,
    },
    session::{INPUT_CAPACITY, Session, SessionDevice},
    settings::{PASSWORDS_MARKER_PATH, is_marked, wait_for_stop},
};

/// Time without a byte of the user or of a program.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Time that the input of a terminal waits for a program that does not read.
const INPUT_LIMIT: Duration = Duration::from_secs(1);
/// Time that a full receive buffer waits for a command that does not read.
const BLOCKED_LIMIT: Duration = Duration::from_secs(5 * 60);
/// Time for the client to close after the end of the session.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);
/// Time for the programs of a session to stop after a lost connection.
const STOP_LIMIT: Duration = Duration::from_secs(2);

/// The largest packet of the key exchange is the key proposal of the client.
const RECEIVE_CAPACITY: usize = 2000;
const TRANSMIT_CAPACITY: usize = {
    // The library sends these packets together at the end of the key exchange:
    // the host key, the public value and the signature, then the change of keys.
    let public_value = if cfg!(feature = "post-quantum-key-exchange") {
        MLKEM768_CIPHERTEXT + 32
    } else {
        32
    };
    let answer = packet(1 + (4 + 51) + (4 + public_value) + (4 + 83)) + packet(1);
    if answer > 1024 { answer } else { 1024 }
};
const MLKEM768_CIPHERTEXT: usize = 1088;

/// The size of an encrypted packet: a length of 4 bytes, the payload with at least
/// 4 bytes of padding, and a tag of 16 bytes. The second key exchange of a
/// connection is encrypted. The packets of the first one are smaller.
const fn packet(payload: usize) -> usize {
    4 + (1 + payload + 4).next_multiple_of(8) + 16
}

const SHELL: &str = "/applications/executables/command_line_shell";

/// What the connections use from the server.
pub(crate) struct Server {
    pub(crate) context: &'static ExecutableContext,
    pub(crate) task: TaskIdentifier,
    pub(crate) key: SignKey,
    pub(crate) connections: Rc<Connections>,
}

pub(crate) struct Connections {
    pub(crate) places: RefCell<Places>,
    /// A place has a new state.
    pub(crate) changed: Signal<NoopRawMutex, ()>,
}

impl Server {
    pub(crate) fn sign_in(&self, index: usize) {
        self.connections.places.borrow_mut().sign_in(index);
        self.connections.changed.signal(());
    }

    fn finish(&self, index: usize) {
        self.connections.places.borrow_mut().finish(index);
        self.connections.changed.signal(());
    }
}

impl Connections {
    /// End the connections without a sign-in, and the sessions if `sessions`.
    pub(crate) fn end(&self, sessions: bool) {
        let places = self.places.borrow();
        for (index, slot) in SLOTS.iter().enumerate() {
            if !places.is_free(index) && (sessions || !places.is_signed_in(index)) {
                slot.end.signal(());
            }
        }
    }

    pub(crate) async fn wait_until_free(&self, index: usize) {
        while !self.places.borrow().is_free(index) {
            self.changed.wait().await;
        }
    }
}

/// The place of one connection. It is free again when the connection ends.
pub(crate) struct Slot {
    pub(crate) device: SessionDevice,
    /// The server ends the connection.
    pub(crate) end: Signal<CriticalSectionRawMutex, ()>,
    interrupt: crate::session::Interrupt,
}

impl Slot {
    pub(crate) const fn new() -> Self {
        Self {
            device: SessionDevice::new(),
            end: Signal::new(),
            interrupt: crate::session::Interrupt::new(),
        }
    }
}

pub(crate) static SLOTS: [Slot; MAXIMUM_CONNECTIONS] = [const { Slot::new() }; MAXIMUM_CONNECTIONS];

pub(crate) fn device_path(index: usize) -> String {
    format!("/devices/secure_shell_{index}")
}

/// One direction of the socket. The protocol library reads and writes at the
/// same time.
///
/// The library does not end when the client closes the socket, so the read half
/// reports the end of the stream. The end of the allowance is the same.
struct Half<'a> {
    socket: &'a TcpSocket,
    allowance: &'a Allowance,
    ended: &'a Signal<NoopRawMutex, ()>,
}

impl ErrorType for Half<'_> {
    type Error = Infallible;
}

/// Zero bytes: the connection ended.
impl Read for Half<'_> {
    async fn read(&mut self, buffer: &mut [u8]) -> Result<usize, Infallible> {
        let limit = self.allowance.readable(buffer.len());
        if limit == 0 && !buffer.is_empty() {
            log::warning!("SSH: too much input before the sign-in");
            self.ended.signal(());
            return Ok(0);
        }
        let buffer = &mut buffer[..limit];
        let count = poll_fn(|context| {
            self.socket.poll_with_mutable(context, |socket, context| {
                match socket.recv_slice(buffer) {
                    Ok(0) if socket.may_recv() => {
                        socket.register_recv_waker(context.waker());
                        Poll::Pending
                    }
                    result => Poll::Ready(result.unwrap_or(0)),
                }
            })
        })
        .await;
        self.allowance.read(count);
        if count == 0 {
            self.ended.signal(());
        }
        Ok(count)
    }
}

impl Write for Half<'_> {
    async fn write(&mut self, buffer: &[u8]) -> Result<usize, Infallible> {
        poll_fn(|context| {
            self.socket.poll_with_mutable(context, |socket, context| {
                match socket.send_slice(buffer) {
                    Ok(0) if !buffer.is_empty() => {
                        socket.register_send_waker(context.waker());
                        Poll::Pending
                    }
                    result => Poll::Ready(Ok(result.unwrap_or(0))),
                }
            })
        })
        .await
    }

    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// A shell or a command that the client starts.
struct Request {
    channel: ChanHandle,
    account: Account,
    command: Option<String>,
    terminal: bool,
}

#[derive(Clone)]
struct Account {
    name: String,
    identifier: UserIdentifier,
}

pub(crate) async fn passwords_are_enabled(server: &Server) -> bool {
    is_marked(server.context, server.task, PASSWORDS_MARKER_PATH).await
}

/// The account of `name`, if it can sign in over the network.
fn find_account(server: &Server, name: &str) -> Option<Account> {
    let users = server.context.users_manager;
    let identifier = users.get_user_identifier(name).ok()?;
    let refused =
        identifier == UserIdentifier::ROOT || users.is_login_disabled(identifier).unwrap_or(true);
    (!refused).then(|| Account {
        name: name.to_string(),
        identifier,
    })
}

async fn check_password(server: &Server, name: &str, password: &str) -> Option<Account> {
    // Unknown names also go to the check, which counts them.
    let context = xila::authentication::Context {
        virtual_file_system: server.context.virtual_file_system,
        task_manager: server.context.task_manager,
        users_manager: server.context.users_manager,
        task: server.task,
    };
    let identifier = shell_authentication::authenticate_network_login(
        &context,
        server.context.time_manager,
        name,
        password,
    )
    .await
    .ok()?;
    find_account(server, name).filter(|account| account.identifier == identifier)
}

async fn check_key(server: &Server, name: &str, key: &[u8; 32]) -> Option<Account> {
    let account = find_account(server, name)?;
    keys::is_authorized(server.context, server.task, account.identifier, key)
        .await
        .unwrap_or(false)
        .then_some(account)
}

impl From<Exhausted> for Error {
    fn from(_: Exhausted) -> Self {
        Self::Custom {
            msg: "too many attempts to sign in",
        }
    }
}

/// Answer the protocol events until the connection ends.
async fn answer(
    (server, index): (&Server, usize),
    protocol: &SSHServer<'_>,
    allowance: &Allowance,
    requests: &Channel<NoopRawMutex, Request, 1>,
) -> sunset::Result<()> {
    let mut account = None;
    let mut channel = None;
    let mut terminal = false;
    // The channel holds one request, and a connection has one.
    let start = |(channel, account), command, terminal| {
        let _ = requests.try_send(Request {
            channel,
            account,
            command,
            terminal,
        });
    };
    loop {
        let mut holder = ProgressHolder::new();
        // Dropping an event refuses it.
        match protocol.progress(&mut holder).await? {
            ServEvent::Hostkeys(event) => {
                allowance.exchange_keys()?;
                event.hostkeys(&[&server.key])?;
            }
            ServEvent::FirstAuth(mut event) => {
                event.set_auth_methods(passwords_are_enabled(server).await, true)?;
            }
            ServEvent::PubkeyAuth(event) => {
                allowance.show_key()?;
                account = match event.pubkey()? {
                    PubKey::Ed25519(key) => {
                        Box::pin(check_key(server, event.username()?, &key.key.0)).await
                    }
                    _ => None,
                };
                if account.is_some() {
                    event.allow()?;
                } else {
                    allowance.refuse()?;
                }
            }
            ServEvent::PasswordAuth(event) => {
                account = if passwords_are_enabled(server).await {
                    Box::pin(check_password(server, event.username()?, event.password()?)).await
                } else {
                    None
                };
                if account.is_some() {
                    event.allow()?;
                } else {
                    allowance.refuse()?;
                }
            }
            ServEvent::Authenticated => {
                allowance.sign_in();
                server.sign_in(index);
            }
            ServEvent::OpenSession(event) => {
                // One session only.
                if allowance.is_signed_in() && channel.is_none() && account.is_some() {
                    channel = Some(event.accept()?);
                }
            }
            ServEvent::SessionPty(event) => {
                terminal = true;
                event.succeed()?;
            }
            ServEvent::SessionShell(event) => {
                if let Some(session) = channel.take().zip(account.take()) {
                    event.succeed()?;
                    start(session, None, terminal);
                }
            }
            ServEvent::SessionExec(event) => {
                let command = event.command().ok().map(ToString::to_string);
                let session = channel.take().zip(account.take());
                if let (Some(session), Some(_)) = (session, &command) {
                    event.succeed()?;
                    start(session, command, terminal);
                }
            }
            // The client can keep its socket open after its goodbye.
            ServEvent::Disconnected(_) | ServEvent::Defunct => return Ok(()),
            // Environment variables, subsystems and window changes.
            _ => {}
        }
    }
}

/// Give the calling task the identity of `account`, and start its shell.
///
/// The task starts as root to open the device. The shell and each program get
/// the user and the group of the account, as after a login on the console.
async fn start_shell(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    path: String,
    account: Account,
    command: Option<String>,
) -> Result<JoinHandle<isize>, executable::Error> {
    let manager = context.task_manager;
    let file_system = context.virtual_file_system;
    let path = path.as_str();
    let standard = Standard::open(&path, &path, &path, task, file_system, context).await?;

    let home = file_system
        .ensure_user_home(task, account.identifier)
        .await?;
    let group = context
        .users_manager
        .get_user_primary_group(account.identifier)
        .map_err(|_| executable::Error::PermissionDenied)?;
    let mut environment = vec![
        EnvironmentVariable::new("User", &account.name),
        EnvironmentVariable::new("HOME", home.as_str()),
    ];
    // The settings that the board gives to each program. The other variables
    // of the server do not reach the session.
    for name in ["PATH", "Host", "TZ"] {
        let variable = manager.get_environment_variable(Manager::ROOT_TASK_IDENTIFIER, name);
        environment.extend(variable);
    }
    manager.replace_environment_variables(task, environment)?;
    manager.set_group(task, group)?;
    // The last privileged operation: no error above leaves a root shell.
    manager.set_user(task, account.identifier)?;

    let arguments = command.map_or_else(Vec::new, |command| vec!["-c".to_string(), command]);
    executable::execute(context, SHELL, arguments, standard, None).await
}

/// Ends the session when the connection ends, also when its future is dropped.
struct HangUp<'a>(&'a Session, &'a SessionDevice);

impl Drop for HangUp<'_> {
    fn drop(&mut self) {
        self.0.hang_up();
        self.1.select(None);
    }
}

/// The task of a session, until it ends.
type Shell = RefCell<Option<(JoinHandle<Result<isize, executable::Error>>, TaskIdentifier)>>;

/// Wait for the end of the task of the session.
async fn join_shell(shell: &Shell) -> Result<isize, executable::Error> {
    let result = poll_fn(|context| match shell.borrow_mut().as_mut() {
        Some((handle, _)) => handle.poll_join(context),
        None => Poll::Ready(Ok(0)),
    })
    .await;
    shell.replace(None);
    result
}

/// Run the shell of `request` and carry its streams.
async fn serve_request(
    server: &Server,
    protocol: &SSHServer<'_>,
    (slot, index): (&'static Slot, usize),
    socket: &TcpSocket,
    request: Request,
    shell: &Shell,
    active: &Cell<bool>,
) -> sunset::Result<()> {
    let Request {
        channel,
        account,
        command,
        terminal,
    } = request;
    let stream = protocol.stdio(channel).await?;
    let connected = socket.with(|socket| socket.state()).await;
    let (mut reader, mut writer) = stream.split();
    let session = Arc::new(Session::new(
        terminal,
        (&slot.interrupt, server.context.task_manager),
    ));
    slot.device.select(Some(session.clone()));
    let _hang_up = HangUp(&session, &slot.device);

    let context = server.context;
    let user = account.identifier.as_u16();
    let path = device_path(index);
    let spawned = context
        .task_manager
        .spawn(
            server.task,
            "Secure shell session",
            None,
            move |task| async move {
                // On the heap only until the shell runs.
                let shell = Box::pin(start_shell(context, task, path, account, command)).await?;
                Ok(shell.join().await)
            },
        )
        .await;
    let Ok(spawned) = spawned else {
        return Err(Error::Custom {
            msg: "no task for the session",
        });
    };
    shell.replace(Some(spawned));
    log::information!("SSH: session of user {user} started");

    let program = async {
        let status = join_shell(shell).await;
        session.finish_output();
        status
    };
    let output = async {
        let mut buffer = [0; 256];
        loop {
            let count = session.receive_output(&mut buffer).await;
            if count == 0 {
                return Ok(());
            }
            active.set(true);
            server.connections.places.borrow_mut().open(index);
            writer.write_all(&buffer[..count]).await?;
        }
    };
    let input = async {
        // The password of `sudo` can be in it.
        let mut buffer = Zeroizing::new([0; 64]);
        let mut program_reads = true;
        let mut sent = 0usize;
        while let Ok(count @ 1..) = reader.read(&mut *buffer).await {
            active.set(true);
            let bytes = &buffer[..count];
            let bytes = if session.is_terminal()
                && let Some(rest) = slot.interrupt.receive(bytes)
            {
                session.discard_input();
                rest
            } else {
                bytes
            };
            // The client or the network ended the TCP connection. The bytes that
            // come before the end of the stream do not hide the new state.
            let disconnected = poll_fn(|context| {
                socket.poll_with_mutable(context, |socket, context| {
                    if socket.state() != connected {
                        return Poll::Ready(());
                    }
                    socket.register_recv_waker(context.waker());
                    Poll::Pending
                })
            });
            // With a full receive buffer, the end of the client cannot arrive.
            let blocked = async {
                loop {
                    Manager::sleep(BLOCKED_LIMIT).await;
                    if socket.get_read_queue_size().await == socket.get_read_capacity().await {
                        log::warning!("SSH: a command does not read its input");
                        return;
                    }
                }
            };
            // While this code does not read, the library gets no input at all:
            // no Control+C, no key exchange and no end of the connection.
            let limit = async {
                if !session.is_terminal() {
                    select(disconnected, blocked).await;
                } else if program_reads {
                    Manager::sleep(INPUT_LIMIT).await;
                }
            };
            match select(session.send_input(bytes), limit).await {
                Either::First(Ok(())) => {
                    program_reads = true;
                    sent = sent.saturating_add(bytes.len());
                    // The queue is smaller, so a command without output runs.
                    if sent > INPUT_CAPACITY {
                        server.connections.places.borrow_mut().open(index);
                    }
                }
                Either::First(Err(_)) => break,
                // As a full terminal does, discard the bytes that remain.
                Either::Second(()) if session.is_terminal() => program_reads = false,
                Either::Second(()) => return,
            }
        }
        session.finish_input();
        // The output continues after the end of the input.
        core::future::pending::<()>().await;
    };
    // A client can close the channel and keep the connection.
    let closed = stream.until_closed();
    let result = select3(join(program, output), input, closed).await;
    log::information!("SSH: session of user {user} ended");
    server.finish(index);
    if let Either3::First((status, output)) = result {
        let output: sunset::Result<()> = output;
        output?;
        let status = match status {
            Ok(status) => status.unsigned_abs().min(255) as u32,
            Err(error) => {
                log::warning!("SSH: cannot start the shell: {error}");
                127
            }
        };
        writer.send_exit_status(status).await?;
        writer.send_eof().await?;
        writer.close_channel().await?;
        Manager::sleep(CLOSE_LIMIT).await;
    }
    Ok(())
}

/// End the connection after a limit of time.
///
/// It counts seconds: when other work stops the device for a longer time, the
/// server reads the bytes that wait before the limit ends. The tests have a
/// shorter `second`.
async fn limit(allowance: &Allowance, active: &Cell<bool>, second: Duration) {
    for count in 0..SIGN_IN_LIMIT {
        let late = count >= KEY_EXCHANGE_LIMIT && !allowance.has_exchanged();
        if allowance.is_signed_in() || late {
            break;
        }
        Manager::sleep(second).await;
    }
    if !allowance.is_signed_in() {
        let missing = if allowance.has_exchanged() {
            "sign-in"
        } else {
            "key exchange"
        };
        log::warning!("SSH: no {missing} in time");
        return;
    }
    loop {
        active.set(false);
        Manager::sleep(IDLE_LIMIT).await;
        if !active.get() {
            log::information!("SSH: idle session closed");
            return;
        }
    }
}

/// Serve the connection of `socket` until it ends, and stop its programs.
pub(crate) async fn serve(
    server: &Server,
    task: TaskIdentifier,
    socket: &TcpSocket,
    slot: &'static Slot,
    index: usize,
) {
    let shell = Shell::new(None);
    let mut buffers = vec![0u8; RECEIVE_CAPACITY + TRANSMIT_CAPACITY].into_boxed_slice();
    let (receive, transmit) = buffers.split_at_mut(RECEIVE_CAPACITY);
    // On the heap, and free before the wait for the programs.
    Box::pin(async {
        let protocol = SSHServer::new(receive, transmit);
        let requests = Channel::new();
        let allowance = Allowance::new();
        let active = Cell::new(false);
        let session = async {
            allowance.wait_for_sign_in().await;
            let request = select(requests.receive(), Manager::sleep(REQUEST_LIMIT)).await;
            let Either::First(request) = request else {
                log::warning!("SSH: no request of a shell in time");
                return;
            };
            // On the heap, only for a connection with a shell.
            let result = Box::pin(serve_request(
                server,
                &protocol,
                (slot, index),
                socket,
                request,
                &shell,
                &active,
            ))
            .await;
            if let Err(error) = result {
                log::warning!("SSH: session failed: {error}");
            }
        };
        let answers = async {
            if let Err(error) = answer((server, index), &protocol, &allowance, &requests).await {
                log::warning!("SSH: connection refused: {error}");
            }
        };
        let ended = Signal::new();
        let half = || Half {
            socket,
            allowance: &allowance,
            ended: &ended,
        };
        let (mut reader, mut writer) = (half(), half());
        // The end comes first: a connection that must end does no more work.
        select5(
            select3(
                slot.end.wait(),
                ended.wait(),
                wait_for_stop(server.context, task),
            ),
            protocol.run(&mut reader, &mut writer),
            answers,
            session,
            limit(&allowance, &active, Duration::from_secs(1)),
        )
        .await;
    })
    .await;
    drop(buffers);

    let started = shell.borrow().as_ref().map(|(_, task)| *task);
    if let Some(task) = started {
        let context = server.context;
        let stopped = xila::lifecycle::tasks::stop(
            context.task_manager,
            task,
            &[],
            || context.time_manager.monotonic_now(),
            STOP_LIMIT,
        )
        .await;
        if stopped.is_err() {
            log::warning!("SSH: a program of a closed session did not stop");
        }
        // A task that remains can open the device of the next session.
        let _ = join_shell(&shell).await;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use sunset::{CliEvent, CliServ, Event, KeyType, Runner};

    fn transfer(from: &mut Runner<impl CliServ>, to: &mut Runner<impl CliServ>) {
        while from.is_output_pending() && to.is_input_ready() {
            let count = to.input(from.output_buf()).unwrap();
            from.consume_output(count);
        }
    }

    /// The client and the server prefer the largest key exchange that they have.
    #[test]
    fn the_buffers_have_room_for_the_key_exchange() {
        // The answer of ML-KEM and the change of keys have 1292 and 28 bytes.
        let expected = if cfg!(feature = "post-quantum-key-exchange") {
            1320
        } else {
            1024
        };
        assert_eq!(TRANSMIT_CAPACITY, expected);

        let mut client_buffers = [[0; 4000]; 2];
        let [receive, transmit] = &mut client_buffers;
        let mut client = Runner::new_client(receive, transmit);
        let (mut receive, mut transmit) = ([0; RECEIVE_CAPACITY], [0; TRANSMIT_CAPACITY]);
        let mut server = Runner::new_server(&mut receive, &mut transmit);
        let key = SignKey::generate(KeyType::Ed25519, None).unwrap();
        for _ in 0..20 {
            if let Event::Cli(CliEvent::Hostkey(_)) = client.progress().unwrap() {
                return;
            }
            transfer(&mut client, &mut server);
            let answers = match server.progress().unwrap() {
                Event::Serv(ServEvent::Hostkeys(event)) => {
                    event.hostkeys(&[&key]).unwrap();
                    true
                }
                _ => false,
            };
            if answers {
                // A later key exchange sends the same packets, but encrypted.
                let (mut answer, mut encrypted, mut count) = (server.output_buf(), 0, 0);
                while let [a, b, c, d, padding, ..] = *answer {
                    let length = u32::from_be_bytes([a, b, c, d]) as usize;
                    encrypted += packet(length - 1 - usize::from(padding));
                    answer = &answer[4 + length..];
                    count += 1;
                }
                assert_eq!(count, 2);
                assert!(encrypted <= TRANSMIT_CAPACITY, "{encrypted} bytes");
            }
            transfer(&mut server, &mut client);
        }
        panic!("no key exchange");
    }

    #[task::test]
    async fn a_stall_of_the_device_does_not_end_a_sign_in() {
        let second = Duration::from_millis(20);
        let (allowance, active) = (Allowance::new(), Cell::new(false));
        let stall = async {
            Manager::sleep(second / 10).await;
            std::thread::sleep(second * u32::from(KEY_EXCHANGE_LIMIT));
            // The server needs some time to read the bytes that waited.
            Manager::sleep(second / 5).await;
            allowance.exchange_keys().unwrap();
            Manager::sleep(second * u32::from(KEY_EXCHANGE_LIMIT)).await;
        };
        let first = select(limit(&allowance, &active, second), stall).await;
        assert!(matches!(first, Either::Second(())));
    }

    #[task::test]
    async fn each_step_of_the_sign_in_has_its_limit() {
        let second = Duration::from_millis(5);
        let active = Cell::new(false);
        let (silent, exchanged, signed_in) = (Allowance::new(), Allowance::new(), Allowance::new());
        exchanged.exchange_keys().unwrap();
        signed_in.sign_in();
        let start = std::time::Instant::now();
        let mut others = core::pin::pin!(select(
            limit(&exchanged, &active, second),
            limit(&signed_in, &active, second),
        ));
        let first = select(limit(&silent, &active, second), others.as_mut()).await;
        assert!(matches!(first, Either::First(())));
        assert!(start.elapsed() >= second * u32::from(KEY_EXCHANGE_LIMIT));
        assert!(matches!(others.await, Either::First(())));
        assert!(start.elapsed() >= second * u32::from(SIGN_IN_LIMIT));
    }
}
