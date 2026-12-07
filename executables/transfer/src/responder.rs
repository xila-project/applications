//! The request loop of a transfer session.
//!
//! Every buffer has a fixed size: one input chunk, the line decoder (one line
//! and one payload), one output line and one file chunk. No buffer depends on
//! the size of a file.

use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::time::Duration;
use embassy_time::with_deadline;
use embedded_i18n::t;
use executable::Standard;
use file_system::{AccessFlags, CreateFlags, Flags, Kind, Path};
use sha2::{Digest, Sha256};
use task::TaskIdentifier;
use transfer_protocol::{
    EntryKind, Event, FailureCode, LineDecoder, MAXIMUM_DATA, MAXIMUM_LINE, Message, VERSION,
    encode_frame,
};
use users::UserIdentifier;
use virtual_file_system::{Directory, DirectoryCapability, File, RemovalMode, VirtualFileSystem};

/// A session ends after this time without a valid request, so that a host
/// that disappears does not keep the console.
const IDLE_TIMEOUT_NANOSECONDS: u64 = 60_000_000_000;

/// Wait between two polls of the console input when it has no byte.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Directory of the executables that `Run` finds by name.
const EXECUTABLES_DIRECTORY: &str = "/applications/executables/";

/// Suffix of the temporary file that a write fills before the rename.
const TEMPORARY_SUFFIX: &str = ".transfer";

type Failure = (FailureCode, String);

/// A write between `WriteBegin` and `WriteEnd`.
struct Write {
    file: File<'static>,
    directory: DirectoryCapability<'static>,
    target: String,
    temporary: String,
    expected: u64,
    written: u64,
    hasher: Sha256,
}

enum Flow {
    Continue,
    End,
}

struct Session<'s> {
    standard: &'s mut Standard<'static>,
    task: TaskIdentifier,
    privileged: bool,
    write: Option<Write>,
    line: [u8; MAXIMUM_LINE],
}

pub async fn serve(standard: &mut Standard<'static>, task: TaskIdentifier) -> Result<(), String> {
    let privileged = session_is_privileged(standard, task).await;
    let mut session = Session {
        standard,
        task,
        privileged,
        write: None,
        line: [0; MAXIMUM_LINE],
    };
    session.send(&session.welcome()).await?;

    let mut decoder = LineDecoder::new();
    let mut input = [0u8; 64];
    let mut deadline = task::deadline_after_nanoseconds(IDLE_TIMEOUT_NANOSECONDS);
    let result = 'session: loop {
        // A ready read can win over an expired deadline when input is continuous.
        if embassy_time::Instant::now() >= deadline {
            break Ok(());
        }
        let count = match with_deadline(deadline, session.standard.input().read(&mut input)).await {
            Err(_) | Ok(Ok(0)) => break Ok(()),
            Ok(Ok(count)) => count,
            Ok(Err(io_error::Kind::WouldBlock)) => {
                task::sleep(POLL_INTERVAL).await;
                continue;
            }
            Ok(Err(error)) => break Err(t!("errors.console_read", error = error).to_string()),
        };
        for &byte in &input[..count] {
            let message = match decoder.push(byte) {
                Some(Event::Interrupt) => break 'session Ok(()),
                Some(Event::Line {
                    frame: Some(Ok(message)),
                    ..
                }) if message.is_request() => message,
                _ => continue,
            };
            match session.handle(message).await {
                Ok(Flow::Continue) => {
                    deadline = task::deadline_after_nanoseconds(IDLE_TIMEOUT_NANOSECONDS);
                }
                Ok(Flow::End) => break 'session Ok(()),
                Err(error) => break 'session Err(error),
            }
        }
    };
    session.abort_write().await;
    result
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
    let Ok(user) = tasks.get_user(task).await else {
        return false;
    };
    let Ok(parent) = tasks.get_parent(task).await else {
        return false;
    };
    let Ok(parent_user) = tasks.get_user(parent).await else {
        return false;
    };
    is_privileged(users, user).await && is_privileged(users, parent_user).await
}

async fn is_privileged(users: &users::Manager, user: UserIdentifier) -> bool {
    if user == UserIdentifier::ROOT {
        return true;
    }
    let Ok(groups) = users.get_user_groups(user).await else {
        return false;
    };
    for group in groups {
        if users
            .get_group_name(group)
            .await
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

fn failure(context: &str, error: io_error::Kind) -> Failure {
    let code = match error {
        io_error::Kind::NotFound => FailureCode::NotFound,
        io_error::Kind::PermissionDenied => FailureCode::PermissionDenied,
        _ => FailureCode::Failed,
    };
    (
        code,
        t!("errors.detail", operation = context, error = error).to_string(),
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

impl Session<'_> {
    fn welcome(&self) -> Message<'static> {
        Message::Welcome {
            version: VERSION,
            privileged: self.privileged,
            maximum_data: MAXIMUM_DATA as u16,
        }
    }

    fn virtual_file_system(&self) -> &'static VirtualFileSystem {
        self.standard.context.virtual_file_system
    }

    async fn send(&mut self, message: &Message<'_>) -> Result<(), String> {
        let length = encode_frame(message, &mut self.line)
            .map_err(|error| t!("errors.encode", error = error).to_string())?;
        let output = self.standard.out();
        let mut offset = 0;
        while offset < length {
            let written = output
                .write(&self.line[offset..length])
                .await
                .map_err(|error| t!("errors.console_write", error = error).to_string())?;
            if written == 0 {
                return Err(
                    t!("errors.console_write", error = io_error::Kind::WriteZero).to_string(),
                );
            }
            offset += written;
        }
        output
            .flush()
            .await
            .map_err(|error| t!("errors.console_write", error = error).to_string())
    }

    async fn send_failure(&mut self, (code, text): Failure) -> Result<(), String> {
        let mut end = text.len().min(transfer_protocol::MAXIMUM_TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.send(&Message::Failure {
            code,
            text: &text[..end],
        })
        .await
    }

    fn require_privilege(&self) -> Result<(), Failure> {
        if self.privileged {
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
    async fn handle(&mut self, message: Message<'_>) -> Result<Flow, String> {
        if !matches!(
            message,
            Message::WriteData { .. } | Message::WriteEnd { .. }
        ) {
            self.abort_write().await;
        }
        let result = match message {
            Message::Hello { .. } => {
                let welcome = self.welcome();
                return self.send(&welcome).await.map(|()| Flow::Continue);
            }
            Message::End => {
                self.send(&Message::Done).await?;
                return Ok(Flow::End);
            }
            Message::Statistics { path } => self.statistics(path).await,
            Message::List { path } => self.list(path).await,
            Message::Read { path } => self.read(path).await,
            Message::WriteBegin { path, size } => self.write_begin(path, size).await,
            Message::WriteData { data } => self.write_data(data).await,
            Message::WriteEnd { digest } => self.write_end(digest).await,
            Message::Remove { path } => self.remove(path).await,
            Message::Run { path, arguments } => self.run(path, arguments).await,
            _ => Err((
                FailureCode::InvalidRequest,
                String::from(t!("errors.unexpected_message")),
            )),
        };
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(failure) => self.send_failure(failure).await?,
        }
        Ok(Flow::Continue)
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

    async fn list(&mut self, path: &str) -> Result<Result<(), String>, Failure> {
        let path = absolute(path)?;
        let virtual_file_system = self.virtual_file_system();
        let mut directory = Directory::open(virtual_file_system, self.task, path)
            .await
            .map_err(|error| failure(t!("errors.open_directory"), error))?;
        let result = loop {
            let entry = match directory.read().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break self.send(&Message::Done).await,
                Err(error) => {
                    let _ = directory.close(virtual_file_system).await;
                    return Err(failure(t!("errors.read_directory"), error));
                }
            };
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            let message = Message::Entry {
                kind: entry_kind(entry.kind),
                size: entry.size,
                name: &entry.name,
            };
            if let Err(error) = self.send(&message).await {
                break Err(error);
            }
        };
        let _ = directory.close(virtual_file_system).await;
        Ok(result)
    }

    async fn read(&mut self, path: &str) -> Result<Result<(), String>, Failure> {
        let path = absolute(path)?;
        let virtual_file_system = self.virtual_file_system();
        let mut file = File::open(
            virtual_file_system,
            self.task,
            path,
            Flags::new(AccessFlags::Read, None, None),
        )
        .await
        .map_err(|error| failure(t!("errors.open_file"), error))?;
        let mut hasher = Sha256::new();
        let mut buffer = [0u8; MAXIMUM_DATA];
        let result = loop {
            let count = match file.read(&mut buffer).await {
                Ok(count) => count,
                Err(error) => {
                    let _ = file.close(virtual_file_system).await;
                    // The host already received data: it sees the failure
                    // instead of the end of the file.
                    return Err(failure(t!("errors.read_file"), error));
                }
            };
            if count == 0 {
                let digest: [u8; 32] = hasher.finalize().into();
                break self.send(&Message::DataEnd { digest }).await;
            }
            hasher.update(&buffer[..count]);
            if let Err(error) = self
                .send(&Message::Data {
                    data: &buffer[..count],
                })
                .await
            {
                break Err(error);
            }
        };
        let _ = file.close(virtual_file_system).await;
        Ok(result)
    }

    async fn write_begin(&mut self, path: &str, size: u64) -> Result<Result<(), String>, Failure> {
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
        let temporary = format!("{name}{TEMPORARY_SUFFIX}");
        let file = directory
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
            .map_err(|error| match error {
                io_error::Kind::AlreadyExists | io_error::Kind::SymlinkLoop => (
                    FailureCode::Failed,
                    String::from(t!("errors.temporary_exists")),
                ),
                _ => failure(t!("errors.create_temporary"), error),
            })?;
        self.write = Some(Write {
            file,
            directory,
            target: name.to_string(),
            temporary,
            expected: size,
            written: 0,
            hasher: Sha256::new(),
        });
        Ok(self.send(&Message::Done).await)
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

    async fn write_end(&mut self, digest: [u8; 32]) -> Result<Result<(), String>, Failure> {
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
        let standard = self
            .standard
            .duplicate()
            .await
            .map_err(|error| failure(t!("errors.duplicate_streams"), error))?;
        let handle = executable::execute(self.standard.context, path, arguments, standard, None)
            .await
            .map_err(|error| {
                (
                    FailureCode::Failed,
                    t!("errors.start", path = path.as_str(), error = error).to_string(),
                )
            })?;
        if let Err(error) = self.send(&Message::Done).await {
            return Ok(Err(error));
        }
        let status = handle.join().await;
        let status = i32::try_from(status).unwrap_or(i32::MIN);
        Ok(self.send(&Message::Exited { status }).await)
    }
}
