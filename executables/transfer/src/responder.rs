//! The request loop of a transfer session.
//!
//! Every buffer has a fixed size: one input chunk, the line decoder (one line
//! decoded in place), one output line and one file chunk. No buffer depends on
//! the size of a file.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use console_protocol::{
    EntryKind, Event, FailureCode, Frame, HashAlgorithm, INTERRUPT, LineDecoder, MAXIMUM_DATA,
    MAXIMUM_LINE, MAXIMUM_TEXT, Message, NO_REQUEST, SessionState, VERSION, encode_frame, erase,
    property,
};
use core::{
    future::{Future, poll_fn},
    ops::Range,
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use embassy_time::with_deadline;
use embedded_i18n::t;
use executable::{Launch, Standard};
use file_system::{
    AccessFlags, CreateFlags, Flags, Kind, Path, Permissions, StateFlags, Statistics,
    character_device::{GET_TERMINAL_ATTRIBUTES, SET_TERMINAL_ATTRIBUTES, TerminalAttributes},
};
use sha2::{Digest, Sha256};
use task::{JoinHandle, TaskIdentifier};
use users::{GroupIdentifier, UserIdentifier};
use virtual_file_system::{Directory, DirectoryCapability, File, RemovalMode, VirtualFileSystem};
use zeroize::Zeroizing;

/// A session ends after this time without a valid request, so that a host
/// that disappears does not keep the console.
const IDLE_TIMEOUT_NANOSECONDS: u64 = 60_000_000_000;

/// The same time after a host signed in with frames. The board does not see that
/// a person removed the cable, and the next person must not use the session.
const SIGNED_IN_TIMEOUT_NANOSECONDS: u64 = 10_000_000_000;

/// Time for the rest of a line after the end of the time limit. Without it, the
/// login prompt would take the rest of a frame as a user name, with echo on.
const LINE_TIMEOUT_NANOSECONDS: u64 = 1_000_000_000;

/// Wait between two polls of the console input when it has no byte.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Directory of the executables that `Run` finds by name.
const EXECUTABLES_DIRECTORY: &str = "/applications/executables/";
const NULL_DEVICE: &str = "/devices/standard_io/null";

/// Retries while another task holds the file system lock, one for each
/// [`POLL_INTERVAL`].
const LOCK_RETRIES: usize = 100;

/// Suffix of the temporary file that a write fills before the rename.
const TEMPORARY_SUFFIX: &str = ".transfer";

/// The storage format number as text. The compiler makes it.
const STORAGE_FORMAT: &str = {
    const DIGITS: usize = xila_version::STORAGE_FORMAT.ilog10() as usize + 1;
    const TEXT: [u8; DIGITS] = {
        let mut text = [0; DIGITS];
        let mut rest = xila_version::STORAGE_FORMAT;
        let mut index = DIGITS;
        while index > 0 {
            index -= 1;
            text[index] = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        text
    };
    match core::str::from_utf8(&TEXT) {
        Ok(text) => text,
        Err(_) => unreachable!(),
    }
};

/// Identity of the firmware, from its build. The board build sets the
/// environment variables. The host does not get a value that is not set.
const IDENTITY: [(u8, Option<&str>); 8] = [
    // A number of the firmware and not of the volume, so it needs no sign-in.
    (property::STORAGE_FORMAT, Some(STORAGE_FORMAT)),
    (property::BOARD, option_env!("XILA_BOARD")),
    (property::VERSION, Some(xila::about::get_version_string())),
    (property::COMMIT, xila::about::get_commit()),
    (property::BUILD_DATE, xila::about::get_build_date()),
    (property::TARGET, Some(env!("XILA_TARGET"))),
    (property::FLASH_LAYOUT, option_env!("XILA_FLASH_LAYOUT")),
    (
        property::LOCALE,
        match option_env!("EMBEDDED_I18N_LOCALE") {
            // The texts use this locale without a selection.
            None => Some("en"),
            locale => locale,
        },
    ),
];

// A longer value would end the session.
const _: () = {
    let mut index = 0;
    while index < IDENTITY.len() {
        if let Some(value) = IDENTITY[index].1 {
            assert!(value.len() <= MAXIMUM_TEXT);
        }
        index += 1;
    }
};

#[cfg(feature = "development_debugging")]
mod debugging;
mod sign_in;

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests;

type Failure = (FailureCode, String);

/// A write between `WriteBegin` and `WriteEnd`.
struct Write {
    file: File<'static>,
    directory: DirectoryCapability<'static>,
    target: String,
    temporary: String,
    ownership: Option<(String, UserIdentifier, GroupIdentifier)>,
    expected: u64,
    written: u64,
    hasher: Sha256,
}

enum Flow {
    Continue,
    /// The line was not a request.
    Ignore,
    End,
}

// The buffers of a session can have a password or private data. `Zeroizing`
// overwrites them when they are dropped, also when the task is stopped.
struct ConsoleInput {
    bytes: Zeroizing<[u8; 64]>,
    pending: Range<usize>,
}

/// Overwrite a line that can have a password, also when its frame is damaged.
fn erase_line(decoder: &mut LineDecoder, input: &mut ConsoleInput) {
    #[cfg(test)]
    tests::ERASED_LINES.with(|count| count.set(count.get() + 1));
    decoder.erase();
    input.erase_used();
}

impl ConsoleInput {
    /// Overwrite each byte that does not wait for the decoder. The end of the
    /// block can have bytes of the read before.
    fn erase_used(&mut self) {
        erase(&mut self.bytes[..self.pending.start]);
        erase(&mut self.bytes[self.pending.end..]);
    }

    fn interrupt_pending(&mut self, input: &mut File<'_>) -> io_error::Result<bool> {
        if self.bytes[self.pending.clone()].contains(&INTERRUPT) {
            return Ok(true);
        }
        if self.pending.is_empty() {
            self.pending = 0..0;
        }
        let index = self.pending.end;
        let Some(byte) = self.bytes.get_mut(index) else {
            return Ok(false);
        };

        // The host waits for DataEnd. Read only one byte so an interrupt does
        // not consume the next shell command. Keep any other byte for the decoder.
        let result = pin!(input.read(core::slice::from_mut(byte)))
            .poll(&mut Context::from_waker(Waker::noop()));
        match result {
            Poll::Ready(Ok(0) | Err(io_error::Kind::WouldBlock)) | Poll::Pending => Ok(false),
            Poll::Ready(Ok(_)) => {
                self.pending.end += 1;
                Ok(*byte == INTERRUPT)
            }
            Poll::Ready(Err(error)) => Err(error),
        }
    }
}

struct Session<'s> {
    standard: &'s mut Standard<'static>,
    task: TaskIdentifier,
    state: SessionState,
    /// Whether the login shell started the session, and the host signs in.
    signs_in: bool,
    write: Option<Write>,
    terminal: Option<TerminalAttributes>,
    input: ConsoleInput,
    /// Number of the last request.
    number: u8,
    /// The last frame of the answer. The host can ask for it again.
    line: Zeroizing<[u8; MAXIMUM_LINE]>,
    length: usize,
}

/// Serve the host of the console. `hello` is the frame that the login shell
/// received. The host must then sign in, and the identity of the task gives it
/// no right. Without `hello`, the user started the session in the shell.
pub async fn serve(
    standard: &mut Standard<'static>,
    task: TaskIdentifier,
    hello: Option<&str>,
) -> Result<(), String> {
    let mut input = ConsoleInput {
        bytes: Zeroizing::new([0; 64]),
        pending: 0..0,
    };
    let state = if let Some(hello) = hello {
        // The session answers this frame first, with its number.
        let Some(line) = input.bytes.get_mut(..=hello.len()) else {
            return Err(t!("errors.unexpected_message").into());
        };
        line[..hello.len()].copy_from_slice(hello.as_bytes());
        line[hello.len()] = b'\n';
        input.pending = 0..line.len();
        SessionState::SignInRequired
    } else if session_is_privileged(standard, task).await {
        SessionState::Privileged
    } else {
        SessionState::Unprivileged
    };
    let terminal = match standard.input().control(GET_TERMINAL_ATTRIBUTES, &()).await {
        Ok(attributes) => Some(attributes),
        Err(io_error::Kind::Unsupported | io_error::Kind::InappropriateIoControl) => None,
        Err(error) => return Err(terminal_error(error)),
    };
    let mut session = Session {
        standard,
        task,
        state,
        signs_in: hello.is_some(),
        write: None,
        terminal,
        input,
        number: NO_REQUEST,
        line: Zeroizing::new([0; MAXIMUM_LINE]),
        length: 0,
    };
    let result = match session.set_terminal(TerminalAttributes::RAW).await {
        Ok(()) => serve_requests(&mut session).await,
        Err(error) => Err(error),
    };
    session.abort_write().await;
    result.and(session.restore_terminal().await)
}

fn terminal_error(error: io_error::Kind) -> String {
    t!("errors.terminal_attributes", error = error).to_string()
}

async fn serve_requests(session: &mut Session<'_>) -> Result<(), String> {
    if !session.signs_in {
        // The greeting is the answer to a `Hello` that nobody sent.
        let hello = Message::Hello {
            minimum_version: VERSION,
            maximum_version: VERSION,
        };
        if let Ok(result) = session.change_state(hello).await {
            result?;
        }
    }
    let mut decoder = LineDecoder::new();
    let mut deadline = session.deadline();
    let mut expired = false;
    // Whether the end of a line is missing. The decoder does not count the prefix
    // of a frame.
    let mut open_line = false;
    'session: loop {
        while let Some(index) = session.input.pending.next() {
            let byte = session.input.bytes[index];
            open_line = byte != b'\n';
            let frame = match decoder.push(byte) {
                None => continue,
                Some(Event::Interrupt) => break 'session Ok(()),
                Some(Event::Overflow) => None,
                // A damaged frame gets no answer, and an answer that the console
                // sends back is not a request.
                Some(Event::Line { frame, .. }) => frame
                    .and_then(Result::ok)
                    .filter(|frame| frame.message.map_or(true, |message| message.is_request())),
            };
            let locked = session.is_locked();
            let flow = match frame {
                Some(frame) => session.handle(frame).await,
                None => Ok(Flow::Ignore),
            };
            if locked {
                erase_line(&mut decoder, &mut session.input);
            }
            match flow {
                Ok(Flow::Continue) => (deadline, expired) = (session.deadline(), false),
                Ok(Flow::Ignore) => {}
                Ok(Flow::End) => break 'session Ok(()),
                Err(error) => break 'session Err(error),
            }
        }
        // A ready read can win over an expired deadline when input is continuous.
        if embassy_time::Instant::now() >= deadline {
            if expired || !open_line {
                break Ok(());
            }
            expired = true;
            deadline = task::deadline_after_nanoseconds(LINE_TIMEOUT_NANOSECONDS);
        }
        let result = {
            let (tasks, task) = (session.standard.context.task_manager, session.task);
            let mut read = pin!(session.standard.input().read(&mut *session.input.bytes));
            // A stop request wakes the task and has the effect of a closed console:
            // the shutdown must not wait for the time limit.
            let read = poll_fn(|context| {
                if tasks.termination_requested(task) {
                    return Poll::Ready(Ok(0));
                }
                read.as_mut().poll(context)
            });
            with_deadline(deadline, read).await
        };
        let count = match result {
            Err(_) => continue,
            Ok(Ok(0)) => break Ok(()),
            Ok(Ok(count)) => count,
            Ok(Err(io_error::Kind::WouldBlock)) => {
                task::sleep(POLL_INTERVAL).await;
                continue;
            }
            Ok(Err(error)) => break Err(t!("errors.console_read", error = error).to_string()),
        };
        session.input.pending = 0..count;
    }
}

/// Whether the session user and the user of the invoking task are root or
/// members of the `sudo` group. A set-user-identifier mount of the executable
/// therefore does not grant write access to an unprivileged user.
pub(super) async fn session_is_privileged(
    standard: &Standard<'static>,
    task: TaskIdentifier,
) -> bool {
    let tasks = standard.context.task_manager;
    let users = standard.context.users_manager;
    let Ok(user) = tasks.get_user(task) else {
        return false;
    };
    let Ok(parent) = tasks.get_parent(task) else {
        return false;
    };
    let Ok(parent_user) = tasks.get_user(parent) else {
        return false;
    };
    is_privileged(users, user).await && is_privileged(users, parent_user).await
}

async fn is_privileged(users: &users::Manager, user: UserIdentifier) -> bool {
    if user == UserIdentifier::ROOT {
        return true;
    }
    let Ok(groups) = users.get_user_groups(user) else {
        return false;
    };
    for group in groups {
        if users
            .get_group_name(group)
            .is_ok_and(|name| name == users::names::SUDO_GROUP_NAME)
        {
            return true;
        }
    }
    false
}

fn entry_kind(kind: Kind) -> EntryKind {
    match kind {
        Kind::File => EntryKind::File,
        Kind::Directory => EntryKind::Directory,
        Kind::CharacterDevice => EntryKind::CharacterDevice,
        Kind::BlockDevice => EntryKind::BlockDevice,
        Kind::Pipe => EntryKind::Pipe,
        Kind::Socket => EntryKind::Socket,
        Kind::SymbolicLink => EntryKind::SymbolicLink,
    }
}

fn failure_code(error: io_error::Kind) -> FailureCode {
    match error {
        io_error::Kind::NotFound => FailureCode::NotFound,
        io_error::Kind::PermissionDenied => FailureCode::PermissionDenied,
        io_error::Kind::NoSpace => FailureCode::NoSpace,
        _ => FailureCode::Failed,
    }
}

fn failure(context: &str, error: io_error::Kind) -> Failure {
    (
        failure_code(error),
        t!("errors.detail", operation = context, error = error).to_string(),
    )
}

fn unexpected_message() -> Failure {
    (
        FailureCode::InvalidRequest,
        String::from(t!("errors.unexpected_message")),
    )
}

fn absolute(path: &str) -> Result<&Path, Failure> {
    let parsed = Path::from_str(path);
    if !parsed.is_absolute()
        || !parsed.is_valid()
        || path
            .chars()
            .any(|character| character.is_control() || character == '\\')
        || (path != "/"
            && path[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | "..")))
    {
        return Err((
            FailureCode::InvalidRequest,
            String::from(t!("errors.absolute_path")),
        ));
    }
    Ok(parsed)
}

/// Core only tries the file system lock for a change through an open file.
/// Retry while another task holds it.
async fn set_permissions(file: &mut File<'_>, permissions: Permissions) -> io_error::Result<()> {
    for _ in 0..LOCK_RETRIES {
        match file.set_permissions(permissions).await {
            Err(io_error::Kind::WouldBlock) => task::sleep(POLL_INTERVAL).await,
            result => return result,
        }
    }
    file.set_permissions(permissions).await
}

async fn write_console(output: &mut File<'_>, bytes: &[u8]) -> Result<(), String> {
    let mut offset = 0;
    while offset < bytes.len() {
        let written = output
            .write(&bytes[offset..])
            .await
            .map_err(|error| t!("errors.console_write", error = error).to_string())?;
        if written == 0 {
            return Err(t!("errors.console_write", error = io_error::Kind::WriteZero).to_string());
        }
        offset += written;
    }
    output
        .flush()
        .await
        .map_err(|error| t!("errors.console_write", error = error).to_string())
}

fn list_entry_name(name: &str) -> alloc::borrow::Cow<'_, str> {
    if name.len() <= MAXIMUM_TEXT {
        return name.into();
    }
    let end = name.floor_char_boundary(MAXIMUM_TEXT - 3);
    format!("{}...", &name[..end]).into()
}

fn removal_command(path: &str) -> String {
    let mut command = String::from("rm ");
    // Quote the shell metacharacters that are valid in a transfer path.
    for character in path.chars() {
        if matches!(character, '\'' | '`' | '$' | '&' | ';') {
            command.push('\\');
        }
        command.push(character);
    }
    command.push_str(TEMPORARY_SUFFIX);
    command
}

impl Session<'_> {
    fn virtual_file_system(&self) -> &'static VirtualFileSystem {
        self.standard.context.virtual_file_system
    }

    async fn set_terminal(&mut self, attributes: TerminalAttributes) -> Result<(), String> {
        if self.terminal.is_some() {
            self.standard
                .input()
                .control(SET_TERMINAL_ATTRIBUTES, &attributes)
                .await
                .map_err(terminal_error)?;
        }
        Ok(())
    }

    async fn restore_terminal(&mut self) -> Result<(), String> {
        if let Some(attributes) = self.terminal {
            self.set_terminal(attributes).await?;
        }
        Ok(())
    }

    async fn send(&mut self, message: &Message<'_>) -> Result<(), String> {
        self.length = encode_frame(self.number, message, &mut self.line)
            .map_err(|error| t!("errors.encode", error = error).to_string())?;
        self.send_line().await
    }

    async fn send_line(&mut self) -> Result<(), String> {
        write_console(self.standard.out(), &self.line[..self.length]).await
    }

    async fn send_failure(&mut self, (code, text): Failure) -> Result<(), String> {
        let end = text.floor_char_boundary(MAXIMUM_TEXT);
        self.send(&Message::Failure {
            code,
            text: &text[..end],
        })
        .await
    }

    /// Whether the host sent Control+C to stop the current answer.
    fn interrupted(&mut self) -> Result<bool, String> {
        self.input
            .interrupt_pending(self.standard.input())
            .map_err(|error| t!("errors.console_read", error = error).to_string())
    }

    fn require_privilege(&self) -> Result<(), Failure> {
        if self.state == SessionState::Privileged {
            Ok(())
        } else {
            Err((
                FailureCode::PermissionDenied,
                String::from(t!("errors.privilege")),
            ))
        }
    }

    /// Answer one request. A failure of the request is sent to the host; an
    /// error of the console ends the session.
    async fn handle(&mut self, Frame { number, message }: Frame<'_>) -> Result<Flow, String> {
        if number == NO_REQUEST {
            // Only an answer has this number. The number of the last request
            // stays, so that a repeat of that request still does nothing.
            let last = core::mem::replace(&mut self.number, NO_REQUEST);
            let result = self.send_failure(unexpected_message()).await;
            self.number = last;
            return result.map(|()| Flow::Continue);
        }
        // The number of the last request again means that the host did not get
        // the answer: send its last frame, and do nothing else. `Hello` can come
        // from a new host, which starts to count again.
        let repeated = number == self.number;
        if repeated && !matches!(message, Ok(Message::Hello { .. })) {
            return self.send_line().await.map(|()| Flow::Continue);
        }
        self.number = number;
        if !matches!(
            message,
            Ok(Message::WriteData { .. } | Message::WriteEnd { .. } | Message::Hello { .. })
        ) {
            self.abort_write().await;
        }
        let Ok(message) = message else {
            // This version does not have the request.
            self.send_failure(unexpected_message()).await?;
            return Ok(Flow::Continue);
        };
        let result = match message {
            _ if !self.permits(&message) => Err((
                FailureCode::PermissionDenied,
                String::from(t!("errors.session_state")),
            )),
            Message::Hello {
                minimum_version,
                maximum_version,
            } if !(minimum_version..=maximum_version).contains(&VERSION) => Ok(self
                .send(&Message::UnsupportedVersion {
                    minimum_version: VERSION,
                    maximum_version: VERSION,
                })
                .await),
            Message::Hello { .. }
            | Message::Authenticate { .. }
            | Message::CreateFirstAccount { .. }
            | Message::Enable => self.change_state(message).await,
            Message::End => {
                self.send(&Message::Done).await?;
                return Ok(Flow::End);
            }
            Message::Describe => Ok(self.describe().await),
            Message::Statistics { path } => self.statistics(path).await,
            Message::List { path } => match self.list(path).await {
                Ok(result) => return result,
                Err(failure) => Err(failure),
            },
            Message::Read { path } => match self.read(path).await {
                Ok(result) => return result,
                Err(failure) => Err(failure),
            },
            Message::WriteBegin { path, size, mode } => self.write_begin(path, size, mode).await,
            Message::WriteData { data } => self.write_data(data).await,
            Message::WriteEnd { algorithm, digest } => self.write_end(algorithm, digest).await,
            Message::Remove { path } => self.remove(path).await,
            Message::Run { path, arguments } => self.run(path, arguments).await,
            #[cfg(feature = "development_debugging")]
            Message::DebugRequest(request) => self.debug(request).await,
            _ => Err(unexpected_message()),
        };
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(failure) => self.send_failure(failure).await?,
        }
        // The terminal gives Control+C to the program and to this task. The host
        // sends it one time only, so it must also end the session.
        #[cfg(feature = "terminal-interrupt")]
        if self
            .standard
            .context
            .task_manager
            .termination_requested(self.task)
        {
            return Ok(Flow::End);
        }
        Ok(Flow::Continue)
    }

    /// Send the values that name the board and its firmware, then `Done`. Each
    /// session gets them. Only a session with rights gets the other values.
    async fn describe(&mut self) -> Result<(), String> {
        for (identifier, value) in IDENTITY {
            if let Some(value) = value {
                self.send(&Message::Property { identifier, value }).await?;
            }
        }
        let context = self.standard.context;
        if self.has_rights()
            && let Ok(user) = context.task_manager.get_user(self.task)
            && let Ok(value) = &context.users_manager.get_user_name(user)
        {
            let identifier = property::USER_NAME;
            self.send(&Message::Property { identifier, value }).await?;
        }
        #[cfg(feature = "volume_statistics")]
        if self.has_rights()
            && let Ok(volume) = self
                .virtual_file_system()
                .get_volume_statistics(self.task, &"/")
                .await
        {
            for (identifier, size) in [
                (property::STORAGE_SIZE, volume.size()),
                (property::STORAGE_FREE, volume.free_size()),
            ] {
                let value = &size.to_string();
                self.send(&Message::Property { identifier, value }).await?;
            }
        }
        self.send(&Message::Done).await
    }

    async fn statistics(&mut self, path: &str) -> Result<Result<(), String>, Failure> {
        let path = absolute(path)?;
        let statistics = self
            .virtual_file_system()
            .get_link_statistics_for_task(self.task, &path)
            .await
            .map_err(|error| failure(t!("errors.statistics"), error))?;
        Ok(self
            .send(&Message::FileStatistics {
                kind: entry_kind(statistics.kind),
                size: statistics.size,
            })
            .await)
    }

    async fn list(&mut self, path: &str) -> Result<Result<Flow, String>, Failure> {
        let path = absolute(path)?;
        let virtual_file_system = self.virtual_file_system();
        let mut directory = Directory::open(virtual_file_system, self.task, path)
            .await
            .map_err(|error| failure(t!("errors.open_directory"), error))?;
        let result = loop {
            let entry = match directory.read().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break self.send(&Message::Done).await.map(|()| Flow::Continue),
                Err(error) => {
                    let _ = directory.close(virtual_file_system).await;
                    return Err(failure(t!("errors.read_directory"), error));
                }
            };
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            match self.interrupted() {
                Ok(false) => {}
                Ok(true) => break Ok(Flow::End),
                Err(error) => break Err(error),
            }
            let name = list_entry_name(&entry.name);
            let message = Message::Entry {
                kind: entry_kind(entry.kind),
                size: entry.size,
                name: &name,
            };
            if let Err(error) = self.send(&message).await {
                break Err(error);
            }
        };
        let _ = directory.close(virtual_file_system).await;
        Ok(result)
    }

    async fn read(&mut self, path: &str) -> Result<Result<Flow, String>, Failure> {
        let path = absolute(path)?;
        let virtual_file_system = self.virtual_file_system();
        let not_regular = || {
            (
                FailureCode::InvalidRequest,
                String::from(t!("errors.regular_file_required")),
            )
        };
        let statistics = virtual_file_system
            .get_statistics_for_task(self.task, &path)
            .await
            .map_err(|error| failure(t!("errors.statistics"), error))?;
        if statistics.kind != Kind::File {
            return Err(not_regular());
        }
        let mut file = File::open(
            virtual_file_system,
            self.task,
            path,
            Flags::new(AccessFlags::Read, None, None),
        )
        .await
        .map_err(|error| failure(t!("errors.open_file"), error))?;
        // The name can change between the metadata lookup and the open.
        if !file
            .get_statistics()
            .await
            .is_ok_and(|statistics| statistics.kind == Kind::File)
        {
            let _ = file.close(virtual_file_system).await;
            return Err(not_regular());
        }
        let mut hasher = Sha256::new();
        let mut buffer = Zeroizing::new([0; MAXIMUM_DATA]);
        let result = loop {
            let count = match file.read(&mut *buffer).await {
                Ok(count) => count,
                Err(error) => {
                    // The host already received data: it sees the failure
                    // instead of the end of the file.
                    break Err(failure(t!("errors.read_file"), error));
                }
            };
            match self.interrupted() {
                Ok(false) => {}
                Ok(true) => break Ok(Ok(Flow::End)),
                Err(error) => break Ok(Err(error)),
            }
            if count == 0 {
                let digest: [u8; 32] = hasher.finalize().into();
                break Ok(self
                    .send(&Message::DataEnd {
                        algorithm: HashAlgorithm::Sha256,
                        digest,
                    })
                    .await
                    .map(|()| Flow::Continue));
            }
            hasher.update(&buffer[..count]);
            if let Err(error) = self
                .send(&Message::Data {
                    data: &buffer[..count],
                })
                .await
            {
                break Ok(Err(error));
            }
        };
        let _ = file.close(virtual_file_system).await;
        result
    }

    async fn write_begin(
        &mut self,
        path: &str,
        size: u64,
        mode: Option<u16>,
    ) -> Result<Result<(), String>, Failure> {
        self.require_privilege()?;
        let target = absolute(path)?;
        let Some(name) = target.get_file_name() else {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.file_name")),
            ));
        };
        if name.ends_with(TEMPORARY_SUFFIX) {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.reserved_suffix")),
            ));
        }
        let parent = &path[..path.len() - name.len()];
        let parent = if parent == "/" {
            parent
        } else {
            parent.trim_end_matches('/')
        };
        let directory = self
            .virtual_file_system()
            .pin_directory(self.task, Path::from_str(parent))
            .await
            .map_err(|error| failure(t!("errors.open_directory"), error))?;
        let target = match directory
            .get_statistics(self.task, Path::from_str(name), false)
            .await
        {
            Ok(statistics) if statistics.kind == Kind::File => Some(statistics),
            Ok(_) | Err(io_error::Kind::NotFound) => None,
            Err(error) => return Err(failure(t!("errors.statistics"), error)),
        };
        let temporary = format!("{name}{TEMPORARY_SUFFIX}");
        let file = match directory
            .open_file(
                self.task,
                Path::from_str(&temporary),
                Flags::new(
                    AccessFlags::Write,
                    Some(CreateFlags::CREATE_EXCLUSIVE),
                    None,
                ),
                false,
            )
            .await
        {
            Ok(file) => file,
            Err(io_error::Kind::AlreadyExists | io_error::Kind::SymlinkLoop) => {
                let command = removal_command(path);
                let mut text = t!("errors.temporary_exists", command = command).to_string();
                if text.len() > MAXIMUM_TEXT {
                    text.push('\n');
                    if let Err(error) = write_console(self.standard.out(), text.as_bytes()).await {
                        return Ok(Err(error));
                    }
                    text = String::from(t!("errors.temporary_exists_console"));
                }
                return Err((FailureCode::Failed, text));
            }
            Err(error) => return Err(failure(t!("errors.create_temporary"), error)),
        };
        self.write = Some(Write {
            file,
            directory,
            target: name.to_string(),
            temporary,
            ownership: None,
            expected: size,
            written: 0,
            hasher: Sha256::new(),
        });
        if let Err(failure) = self.prepare_staging_file(mode, target, path).await {
            self.abort_write().await;
            return Err(failure);
        }
        Ok(self.send(&Message::Done).await)
    }

    async fn prepare_staging_file(
        &mut self,
        mode: Option<u16>,
        target: Option<Statistics>,
        path: &str,
    ) -> Result<(), Failure> {
        let metadata = |error| failure(t!("errors.temporary_metadata"), error);
        let write = self.write.as_mut().unwrap();
        // Without a mode from the host, a replacement keeps the bits of the target.
        let mode = mode
            .or_else(|| target.as_ref().map(|target| target.permissions.as_u16()))
            .unwrap_or(0o644);
        // Never set the set-user-identifier, set-group-identifier or sticky bit.
        let permissions = Permissions::from_octal(mode & 0o777).unwrap();
        set_permissions(&mut write.file, permissions)
            .await
            .map_err(metadata)?;
        let Some(target) = target else {
            return Ok(());
        };
        let user = self.standard.context.task_manager.get_user(self.task);
        if user.map_err(|error| metadata(error.into()))? != UserIdentifier::ROOT {
            return Ok(());
        }
        let staged = write.file.get_statistics().await.map_err(metadata)?;
        if (target.user, target.group) != (staged.user, staged.group) {
            let staged_path = format!("{path}{TEMPORARY_SUFFIX}");
            // Refuse before the data. `write_end` checks again.
            self.check_ownership_path(&staged_path).await?;
            self.write.as_mut().unwrap().ownership = Some((staged_path, target.user, target.group));
        }
        Ok(())
    }

    async fn write_data(&mut self, data: &[u8]) -> Result<Result<(), String>, Failure> {
        let Some(write) = self.write.as_mut() else {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.no_write")),
            ));
        };
        if data.len() as u64 > write.expected - write.written {
            self.abort_write().await;
            return Err((
                FailureCode::SizeMismatch,
                String::from(t!("errors.too_many_bytes")),
            ));
        }
        let mut offset = 0;
        while offset < data.len() {
            match write.file.write(&data[offset..]).await {
                Ok(0) => {
                    self.abort_write().await;
                    return Err(failure(t!("errors.write_file"), io_error::Kind::WriteZero));
                }
                Ok(count) => offset += count,
                Err(error) => {
                    self.abort_write().await;
                    return Err(failure(t!("errors.write_file"), error));
                }
            }
        }
        write.hasher.update(data);
        write.written += data.len() as u64;
        Ok(self.send(&Message::Done).await)
    }

    async fn write_end(
        &mut self,
        algorithm: HashAlgorithm,
        digest: [u8; 32],
    ) -> Result<Result<(), String>, Failure> {
        let HashAlgorithm::Sha256 = algorithm;
        let Some(write) = self.write.take() else {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.no_write")),
            ));
        };
        let virtual_file_system = self.virtual_file_system();
        let Write {
            file,
            directory,
            target,
            temporary,
            ownership,
            expected,
            written,
            hasher,
        } = write;
        let closed = file.close(virtual_file_system).await;
        let check = if written != expected {
            Err((
                FailureCode::SizeMismatch,
                t!(
                    "errors.size_mismatch",
                    written = written,
                    expected = expected
                )
                .to_string(),
            ))
        } else if <[u8; 32]>::from(hasher.finalize()) != digest {
            Err((
                FailureCode::DigestMismatch,
                String::from(t!("errors.digest_mismatch")),
            ))
        } else {
            closed.map_err(|error| failure(t!("errors.close_file"), error))
        };
        let temporary = Path::from_str(&temporary);
        let check = match (check, ownership) {
            (Ok(()), Some((path, user, group))) => {
                self.preserve_ownership(&path, user, group).await
            }
            (result, _) => result,
        };
        let result = match check {
            Ok(()) => directory
                .rename(self.task, temporary, &directory, Path::from_str(&target))
                .await
                .map_err(|error| failure(t!("errors.commit_write"), error)),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            let _ = directory
                .remove(self.task, temporary, RemovalMode::NonDirectory)
                .await;
            return Err(error);
        }
        Ok(self.send(&Message::Done).await)
    }

    async fn preserve_ownership(
        &self,
        path: &str,
        user: UserIdentifier,
        group: GroupIdentifier,
    ) -> Result<(), Failure> {
        self.check_ownership_path(path).await?;
        self.virtual_file_system()
            .set_ownership(self.task, path, Some(user), Some(group))
            .await
            .map_err(|error| failure(t!("errors.temporary_metadata"), error))
    }

    /// Core only supports changing ownership by path. Each component must be a
    /// directory controlled by root to protect the lookup.
    async fn check_ownership_path(&self, path: &str) -> Result<(), Failure> {
        let (parent, _) = path.rsplit_once('/').unwrap();
        let check = async {
            self.check_root_directory("/").await?;
            for (index, _) in parent.match_indices('/').skip(1) {
                self.check_root_directory(&parent[..index]).await?;
            }
            if !parent.is_empty() {
                self.check_root_directory(parent).await?;
            }
            Ok(())
        };
        check.await.map_err(|error| match error {
            io_error::Kind::PermissionDenied => (
                FailureCode::PermissionDenied,
                String::from(t!("errors.ownership_path")),
            ),
            error => failure(t!("errors.temporary_metadata"), error),
        })
    }

    async fn check_root_directory(&self, path: &str) -> io_error::Result<()> {
        let statistics = self
            .virtual_file_system()
            .get_link_statistics_for_task(self.task, &path)
            .await?;
        if crate::root_controls(statistics, Kind::Directory) {
            Ok(())
        } else {
            Err(io_error::Kind::PermissionDenied)
        }
    }

    /// Close and remove the temporary file of an unfinished write.
    async fn abort_write(&mut self) {
        if let Some(write) = self.write.take() {
            let virtual_file_system = self.virtual_file_system();
            let _ = write.file.close(virtual_file_system).await;
            let _ = write
                .directory
                .remove(
                    self.task,
                    Path::from_str(&write.temporary),
                    RemovalMode::NonDirectory,
                )
                .await;
        }
    }

    async fn remove(&mut self, path: &str) -> Result<Result<(), String>, Failure> {
        self.require_privilege()?;
        let path = absolute(path)?;
        if path.as_str().ends_with(TEMPORARY_SUFFIX) {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.reserved_suffix")),
            ));
        }
        self.virtual_file_system()
            .remove(self.task, path)
            .await
            .map_err(|error| failure(t!("errors.remove"), error))?;
        Ok(self.send(&Message::Done).await)
    }

    async fn run(&mut self, path: &str, arguments: &str) -> Result<Result<(), String>, Failure> {
        self.require_privilege()?;
        let path = if path.starts_with('/') {
            String::from(path)
        } else if !path.is_empty() && !path.contains('/') {
            format!("{EXECUTABLES_DIRECTORY}{path}")
        } else {
            return Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.run_path")),
            ));
        };
        let path = absolute(&path)?;
        let arguments: Vec<String> = if arguments.is_empty() {
            Vec::new()
        } else {
            arguments.split('\0').map(String::from).collect()
        };
        let file_system = self.virtual_file_system();
        let streams = async {
            // The console belongs to the host. A program of root can still open it.
            let input = File::open(
                file_system,
                self.task,
                NULL_DEVICE,
                AccessFlags::Read.into(),
            );
            let input = input.await?;
            let (output, writer) =
                File::create_unnamed_pipe(file_system, MAXIMUM_DATA, StateFlags::empty())?;
            let errors = writer.duplicate().await?;
            Ok::<_, io_error::Kind>((
                output,
                Standard::new(self.standard.context, input, writer, errors),
            ))
        };
        let (output, standard) = streams
            .await
            .map_err(|error| failure(t!("errors.open_streams"), error))?;
        if let Err(error) = self.restore_terminal().await {
            return Ok(Err(error));
        }
        let launch = Launch::default();
        #[cfg(feature = "terminal-interrupt")]
        let launch = launch.with_parent_interrupts();
        let started = executable::execute_with(
            self.standard.context,
            path,
            arguments,
            standard,
            None,
            launch,
        )
        .await;
        let result = match started {
            Ok(program) => match self.forward(output, program).await {
                Ok(result) => Ok(result),
                Err(error) => return Ok(Err(error)),
            },
            Err(error) => {
                let code = match &error {
                    executable::Error::FileSystem(error) => failure_code(*error),
                    executable::Error::PermissionDenied => FailureCode::PermissionDenied,
                    _ => FailureCode::Failed,
                };
                let text = t!("errors.start", path = path.as_str(), error = error).to_string();
                Err((code, text))
            }
        };
        if let Err(error) = self.set_terminal(TerminalAttributes::RAW).await {
            return Ok(Err(error));
        }
        let (status, output_size) = result?;
        let status = i32::try_from(status).unwrap_or(i32::MIN);
        let message = Message::Exited {
            status,
            output_size,
        };
        Ok(self.send(&message).await)
    }

    /// Confirm the start of a program, send its output, and return its status and
    /// the size of the output.
    ///
    /// After an error of the console, the next write of the program fails.
    async fn forward(
        &mut self,
        mut output: File<'static>,
        mut program: JoinHandle<isize>,
    ) -> Result<(isize, u32), String> {
        let mut buffer = Zeroizing::new([0; MAXIMUM_DATA]);
        let (mut count, mut status) = (None, None);
        let mut output_size = 0_u32;
        loop {
            let is_open = count != Some(0);
            if is_open {
                let message = match count {
                    None => Message::Done,
                    Some(count) => {
                        output_size = output_size.wrapping_add(count as u32);
                        Message::Data {
                            data: &buffer[..count],
                        }
                    }
                };
                self.send(&message).await?;
            }
            if let Some(status) = status {
                return Ok((status, output_size));
            }
            let mut read = pin!(output.read(&mut *buffer));
            let next = poll_fn(|context| {
                // Before the read: after the end of the program, one read gets
                // the complete pipe. Another program can keep the pipe open.
                if let Poll::Ready(value) = program.poll_join(context) {
                    status = Some(value);
                }
                if is_open && let Poll::Ready(result) = read.as_mut().poll(context) {
                    return Poll::Ready(result.unwrap_or(0));
                }
                match status {
                    Some(_) => Poll::Ready(0),
                    None => Poll::Pending,
                }
            });
            count = Some(next.await);
        }
    }
}
