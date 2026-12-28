//! `/devices/notifications`: the queue of messages for the user.
//!
//! One `write` posts one message, a UTF-8 text:
//!
//! ```text
//! <level><title>\n<text>
//! ```
//!
//! The level is one digit (see [`Level`]). The text is optional and can end with
//! one line break. Use one buffer for each message: a vectored write posts one
//! message for each buffer. The device ignores a write of only one line break,
//! because `echo "3Title"` writes the line break separately.
//!
//! The device refuses a message with `InvalidArgument` if the level is unknown,
//! the title is blank, a part is longer than its limit, or the bytes are not
//! UTF-8. It replaces each control character, each line or paragraph separator and
//! each mark that changes the direction of the text with a space. It removes the
//! zero width space, the word joiner and the byte order mark, so a title of only
//! these characters is blank.
//!
//! A program has at most [`MAXIMUM_WAITING_FOR_EACH_PROGRAM`] messages in the
//! queue. A new message then replaces its oldest one.
//!
//! A message is verified when its user is root or a service, or when its source is
//! a verified package. In a full queue, a verified message replaces the oldest
//! message that is not verified. Without such a message, and for a message that is
//! not verified, a new message replaces the oldest message of a program that has
//! two, or else its own message. If this is not possible, the write fails with
//! `NoSpace`. A write never waits.
//!
//! One `read` removes the oldest message and gives one record, which
//! [`Notification::parse`] decodes:
//!
//! ```text
//! <level><user>\n<source>\n<title>\n<text>
//! ```
//!
//! The user is a number. The source is the name of the program that opened the
//! node: a verified package after `PACKAGE_NAME_PREFIX`, or else the name of a
//! file, which the user can choose. Zero bytes mean that the queue is empty. A
//! buffer smaller than the record gives `InvalidArgument`, and the message stays. Use
//! a buffer of [`MAXIMUM_RECORD_LENGTH`] bytes.

use alloc::{boxed::Box, format, string::String};
use core::{cell::RefCell, task::Poll};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use xila::{
    file_system::{
        self, BaseOperations, CharacterDevice, Context, MountOperations, PACKAGE_NAME_PREFIX,
        Permission, Permissions, Size, Special,
    },
    io_error::{Kind, Result},
    task::TaskIdentifier,
    users::{GroupIdentifier, UserIdentifier},
    virtual_file_system::{ItemStatic, VirtualFileSystem},
};

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests;

/// Path of the node.
pub(crate) const PATH: &str = "/devices/notifications";

/// Number of messages in the queue.
const MAXIMUM_WAITING: usize = 6;
/// Number of messages of one program in the queue.
const MAXIMUM_WAITING_FOR_EACH_PROGRAM: usize = 2;
/// Longest title, in bytes.
const MAXIMUM_TITLE_LENGTH: usize = 48;
/// Longest text, in bytes.
const MAXIMUM_TEXT_LENGTH: usize = 128;
/// Longest source, in bytes: the prefix and the longest package identifier.
const MAXIMUM_SOURCE_LENGTH: usize = PACKAGE_NAME_PREFIX.len() + 96;

/// Longest record: the level, the user, the source, the title, the text and the
/// three line breaks between them.
pub(crate) const MAXIMUM_RECORD_LENGTH: usize =
    1 + 5 + MAXIMUM_SOURCE_LENGTH + MAXIMUM_TITLE_LENGTH + MAXIMUM_TEXT_LENGTH + 3;

/// The importance of a message, with the numbers of the log levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Level {
    /// The user must act.
    Error = b'1',
    /// The user can prevent a problem.
    Warning = b'2',
    /// No action is necessary.
    Information = b'3',
}

impl Level {
    /// Return the level of a digit.
    const fn from_digit(digit: u8) -> Option<Self> {
        match digit {
            b'1' => Some(Self::Error),
            b'2' => Some(Self::Warning),
            b'3' => Some(Self::Information),
            _ => None,
        }
    }
}

/// A message, as the reader gets it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Notification<'a> {
    /// The importance of the message.
    pub(crate) level: Level,
    /// The user of the program.
    pub(crate) user: u16,
    /// The verified package after [`PACKAGE_NAME_PREFIX`], or else the name of a
    /// file, which the user can choose. See [`Self::get_package`].
    pub(crate) source: &'a str,
    /// The title. Do not trust it: show the source too.
    pub(crate) title: &'a str,
    /// The text, which can be empty. Do not trust it.
    pub(crate) text: &'a str,
}

impl<'a> Notification<'a> {
    /// Decode the record of one `read`.
    pub(crate) fn parse(record: &'a [u8]) -> Option<Self> {
        let level = Level::from_digit(*record.first()?)?;
        let mut parts = core::str::from_utf8(&record[1..]).ok()?.split('\n');
        let notification = Self {
            level,
            user: parts.next()?.parse().ok()?,
            source: parts.next()?,
            title: parts.next()?,
            text: parts.next()?,
        };
        parts.next().is_none().then_some(notification)
    }

    /// Whether root, a service or a verified package sent the message.
    pub(crate) fn is_verified(&self) -> bool {
        has_verified_origin(UserIdentifier::new(self.user), self.source)
    }

    /// The identifier of the package that sent the message, or `None` for a program
    /// that no package verifies. Show the difference to the user.
    pub(crate) fn get_package(&self) -> Option<&'a str> {
        self.source.strip_prefix(PACKAGE_NAME_PREFIX)
    }
}

/// The records from the oldest to the newest. The free places are at the end.
type Queue = [Option<Box<str>>; MAXIMUM_WAITING];

/// The user and the source of the opening, as they are in a record. Each part ends
/// with a line break, so no origin is the start of another one.
struct Origin(Box<str>);

/// The device of the message queue.
struct NotificationDevice(Mutex<CriticalSectionRawMutex, RefCell<Queue>>);

static DEVICE: NotificationDevice =
    NotificationDevice(Mutex::new(RefCell::new([const { None }; MAXIMUM_WAITING])));

/// Mount the queue at `/devices/notifications`. Each user can write, and only the
/// owner can read.
///
/// A board with the graphical shell calls this one time, before it starts a service
/// or a session. `task` must have the user root, which then owns the node.
///
/// # Errors
///
/// [`Kind::PermissionDenied`] if the user of `task` is not root: the owner of the
/// node reads the messages of each program. [`Kind::AlreadyExists`] if the path has
/// an entry. Other errors come from the file system.
pub async fn mount(virtual_file_system: &VirtualFileSystem, task: TaskIdentifier) -> Result<()> {
    // Only root can give a group to a node, so the mount of another user fails.
    virtual_file_system
        .mount_static_with_access(
            task,
            PATH,
            ItemStatic::CharacterDevice(&DEVICE),
            Some(GroupIdentifier::ROOT),
            Permissions::new(
                Permission::READ_WRITE,
                Permission::Write,
                Permission::Write,
                Special::NONE,
            ),
        )
        .await
}

/// Return the character as a record has it: a space for a character that controls a
/// terminal, starts a line or changes the direction of the text, and `None` for a
/// character without width.
fn make_printable(character: char) -> Option<char> {
    match character {
        '\u{200b}' | '\u{2060}' | '\u{feff}' => None,
        '\u{061c}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}' => Some(' '),
        _ if character.is_control() => Some(' '),
        _ => Some(character),
    }
}

fn push_printable(record: &mut String, text: &str) {
    record.extend(text.chars().filter_map(make_printable));
}

/// Make the record of a message.
fn encode(origin: &Origin, message: &[u8]) -> Result<Box<str>> {
    // The first check limits the work on the bytes of the program.
    if message.len() > 1 + MAXIMUM_TITLE_LENGTH + 1 + MAXIMUM_TEXT_LENGTH + 1 {
        return Err(Kind::InvalidArgument);
    }
    let (&digit, message) = message.split_first().ok_or(Kind::InvalidArgument)?;
    let level = Level::from_digit(digit).ok_or(Kind::InvalidArgument)?;
    let message = core::str::from_utf8(message).map_err(|_| Kind::InvalidArgument)?;
    let (title, text) = message.split_once('\n').unwrap_or((message, ""));
    let text = text.strip_suffix('\n').unwrap_or(text);
    let is_blank = title
        .chars()
        .filter_map(make_printable)
        .all(char::is_whitespace);
    if is_blank || title.len() > MAXIMUM_TITLE_LENGTH || text.len() > MAXIMUM_TEXT_LENGTH {
        return Err(Kind::InvalidArgument);
    }

    let mut record = String::new();
    record
        .try_reserve_exact(1 + origin.0.len() + title.len() + 1 + text.len())
        .map_err(|_| Kind::OutOfMemory)?;
    record.push(char::from(level as u8));
    record.push_str(&origin.0);
    push_printable(&mut record, title);
    record.push('\n');
    push_printable(&mut record, text);
    Ok(record.into_boxed_str())
}

/// The user and the source of a record.
fn origin(record: &str) -> (Option<&str>, Option<&str>) {
    let mut lines = record[1..].split('\n');
    (lines.next(), lines.next())
}

/// Whether the user is root or a service, or the source a verified package. A user
/// cannot choose such an origin: the name of a file has no `/`.
fn has_verified_origin(user: UserIdentifier, source: &str) -> bool {
    user == UserIdentifier::ROOT || user.is_service() || source.starts_with(PACKAGE_NAME_PREFIX)
}

/// Whether the origin of the record is verified.
fn is_verified(record: &str) -> bool {
    let (user, source) = origin(record);
    user.and_then(|user| user.parse().ok())
        .zip(source)
        .is_some_and(|(user, source)| has_verified_origin(UserIdentifier::new(user), source))
}

/// The oldest record of a source that also has a newer one.
fn find_repeated(queue: &Queue) -> Option<usize> {
    let mut records = queue.iter().map_while(|record| record.as_deref());
    records.clone().position(|record| {
        records.next();
        records.clone().any(|newer| origin(newer) == origin(record))
    })
}

/// Take the record at `index` and move the free place to the end.
fn remove(queue: &mut Queue, index: usize) -> Option<Box<str>> {
    let record = queue[index].take();
    queue[index..].rotate_left(1);
    record
}

impl NotificationDevice {
    fn with_queue<R>(&self, operation: impl FnOnce(&mut Queue) -> R) -> R {
        self.0.lock(|queue| operation(&mut queue.borrow_mut()))
    }
}

impl BaseOperations for NotificationDevice {
    fn close(&self, context: &mut Context) -> Result<()> {
        context.take_private_data_of_type::<Origin>();
        Ok(())
    }

    fn read(
        &self,
        _context: &mut Context,
        _cx: &mut core::task::Context<'_>,
        buffer: &mut [u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        file_system::ready(|| {
            let record = self.with_queue(|queue| match &queue[0] {
                Some(record) if record.len() > buffer.len() => Err(Kind::InvalidArgument),
                _ => Ok(remove(queue, 0)),
            })?;
            let Some(record) = record else {
                return Ok(0);
            };
            buffer[..record.len()].copy_from_slice(record.as_bytes());
            Ok(record.len())
        })
    }

    fn write(
        &self,
        context: &mut Context,
        _cx: &mut core::task::Context<'_>,
        message: &[u8],
        _: Size,
    ) -> Poll<Result<usize>> {
        file_system::ready(|| {
            // The second write of `echo`.
            if message == b"\n" {
                return Ok(1);
            }
            let origin = context
                .get_private_data_of_type::<Origin>()
                .ok_or(Kind::InvalidState)?;
            let record = encode(origin, message)?;
            let verified = is_verified(&record);
            let mut record = Some(record);
            // The old record and a refused one are freed after the critical section.
            let replaced = self.with_queue(|queue| -> Result<_> {
                let is_own = |record: &Option<Box<str>>| {
                    record
                        .as_ref()
                        .is_some_and(|record| record[1..].starts_with(&*origin.0))
                };
                let waiting = queue.iter().filter(|record| is_own(record)).count();
                let oldest = queue.iter().position(is_own);
                let index = if waiting >= MAXIMUM_WAITING_FOR_EACH_PROGRAM {
                    oldest
                } else if queue.iter().all(Option::is_some) {
                    // Programs with the names of many files must not keep a verified
                    // message out.
                    let unverified = verified
                        .then(|| {
                            queue
                                .iter()
                                .flatten()
                                .position(|record| !is_verified(record))
                        })
                        .flatten();
                    unverified.or_else(|| find_repeated(queue)).or(oldest)
                } else {
                    None
                };
                let replaced = index.and_then(|index| remove(queue, index));
                let free = queue
                    .iter_mut()
                    .find(|record| record.is_none())
                    .ok_or(Kind::NoSpace)?;
                *free = record.take();
                Ok(replaced)
            });
            replaced.map(|_| message.len())
        })
    }

    fn clone_context(&self, context: &Context) -> Result<Context> {
        let origin = context
            .get_private_data_of_type::<Origin>()
            .ok_or(Kind::InvalidState)?;
        Ok(Context::new(Some(Origin(origin.0.clone()))))
    }
}

impl MountOperations for NotificationDevice {}

impl CharacterDevice for NotificationDevice {
    fn open_for(
        &self,
        context: &mut Context,
        user: UserIdentifier,
        program: &dyn Fn() -> Result<String>,
    ) -> Result<()> {
        let program = program()?;
        // The name of a file can have control characters.
        let mut source = String::new();
        push_printable(
            &mut source,
            &program[..program.floor_char_boundary(MAXIMUM_SOURCE_LENGTH)],
        );
        let origin = format!("{}\n{source}\n", user.as_u16()).into_boxed_str();
        context.set_private_data(Box::new(Origin(origin)));
        Ok(())
    }
}
