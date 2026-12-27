//! The key of the device and the keys that open an account.

use alloc::{string::String, vec, vec::Vec};
use sha2::{Digest, Sha256};
use sunset_async::sunset::ed25519_dalek::SigningKey;
use xila::{
    executable::ExecutableContext,
    file_system::{
        AccessFlags, CreateFlags, Flags, Kind as FileKind, Path, Permissions, Statistics,
    },
    io_error::{Kind, Result},
    task::TaskIdentifier,
    users::UserIdentifier,
    virtual_file_system::File,
};
use zeroize::Zeroizing;

/// A factory reset removes the files of the owner: their names start with `owner-`.
pub(crate) const HOST_KEY_PATH: &str = "/configuration/system/owner-secure_shell_host_key";
pub(crate) const HOST_KEY_TEMPORARY_PATH: &str =
    "/configuration/system/owner-secure_shell_host_key.new";
/// The file of the OpenSSH servers, below the home of the user.
const AUTHORIZED_KEYS: [&str; 2] = ["/.ssh", "/.ssh/authorized_keys"];
const MAXIMUM_AUTHORIZED_KEYS_BYTES: usize = 4096;

/// The name of the algorithm in the files and in the protocol.
const ALGORITHM: &str = "ssh-ed25519";
const PUBLIC_KEY_BYTES: usize = 32;
const BLOB_BYTES: usize = 4 + ALGORITHM.len() + 4 + PUBLIC_KEY_BYTES;

/// Encode with the standard base64 alphabet, without padding.
fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let bits = group
            .iter()
            .fold(0u32, |bits, &byte| bits << 8 | u32::from(byte))
            << (8 * (3 - group.len()));
        for index in 0..=group.len() {
            text.push(ALPHABET[(bits >> (18 - 6 * index)) as usize & 63].into());
        }
    }
    text
}

/// The public key in the wire format of the protocol.
fn blob(public_key: &[u8; PUBLIC_KEY_BYTES]) -> [u8; BLOB_BYTES] {
    let mut blob = [0; BLOB_BYTES];
    blob[3] = ALGORITHM.len() as u8;
    blob[4..15].copy_from_slice(ALGORITHM.as_bytes());
    blob[18] = PUBLIC_KEY_BYTES as u8;
    blob[19..].copy_from_slice(public_key);
    blob
}

/// The fingerprint that the clients show for `public_key`.
pub(crate) fn fingerprint(public_key: &[u8; PUBLIC_KEY_BYTES]) -> String {
    let digest = Sha256::digest(blob(public_key));
    let mut text = String::from("SHA256:");
    text.push_str(&encode_base64(&digest));
    text
}

/// Whether a line of `file` is exactly this key. A line with options is not a
/// match, because the server does not apply them.
fn contains_key(file: &str, public_key: &[u8; PUBLIC_KEY_BYTES]) -> bool {
    let encoded = encode_base64(&blob(public_key));
    file.lines().any(|line| {
        let mut words = line.split_ascii_whitespace();
        words.next() == Some(ALGORITHM) && words.next() == Some(&encoded)
    })
}

fn parse_host_key(file: &[u8]) -> Option<SigningKey> {
    let text = core::str::from_utf8(file).ok()?.trim_end();
    let digits = text.strip_prefix(ALGORITHM)?.strip_prefix(' ')?.as_bytes();
    let mut seed = Zeroizing::new([0u8; 32]);
    if digits.len() != 2 * seed.len() {
        return None;
    }
    for (byte, pair) in seed.iter_mut().zip(digits.as_chunks::<2>().0) {
        let digit = |digit: u8| char::from(digit).to_digit(16);
        *byte = (digit(pair[0])? << 4 | digit(pair[1])?) as u8;
    }
    Some(SigningKey::from_bytes(&seed))
}

fn format_host_key(seed: &[u8; 32]) -> Zeroizing<String> {
    // The capacity is the full length: the text never moves.
    let mut text = Zeroizing::new(String::with_capacity(ALGORITHM.len() + 2 + 2 * seed.len()));
    text.push_str(ALGORITHM);
    text.push(' ');
    for byte in seed {
        for digit in [byte >> 4, byte & 15] {
            text.push(char::from_digit(digit.into(), 16).unwrap_or('0'));
        }
    }
    text.push('\n');
    text
}

/// Read the key of the device.
///
/// A file that is damaged or that another user can change is an error. The
/// server never replaces a key that a client can know.
pub(crate) async fn load_host_key(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> Result<SigningKey> {
    let file_system = context.virtual_file_system;
    let statistics = file_system
        .get_link_statistics_for_task(task, &HOST_KEY_PATH)
        .await?;
    if statistics.kind != FileKind::File
        || statistics.user != UserIdentifier::ROOT
        || statistics.permissions.as_u16() & 0o077 != 0
    {
        return Err(Kind::PermissionDenied);
    }
    let mut file = Zeroizing::new(Vec::with_capacity(128));
    File::read_from_path(file_system, task, HOST_KEY_PATH, &mut file).await?;
    parse_host_key(&file).ok_or(Kind::InvalidData)
}

/// Read the key of the device, and make it if the device has none.
///
/// Only the one server that runs calls it, so no other task writes the file.
pub(crate) async fn load_or_make_host_key(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> Result<SigningKey> {
    match load_host_key(context, task).await {
        Err(Kind::NotFound) => make_host_key(context, task).await,
        key => key,
    }
}

async fn make_host_key(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
) -> Result<SigningKey> {
    let file_system = context.virtual_file_system;
    let mut seed = Zeroizing::new([0u8; 32]);
    File::read_slice_from_character_device(
        file_system,
        task,
        "/devices/random/source",
        seed.as_mut(),
    )
    .await?;
    if seed.iter().all(|byte| *byte == 0) {
        return Err(Kind::InputOutput);
    }
    // A temporary file remains after a loss of power.
    let _ = file_system
        .remove(task, Path::from_str(HOST_KEY_TEMPORARY_PATH))
        .await;
    let mut file = File::open_with_permissions(
        file_system,
        task,
        HOST_KEY_TEMPORARY_PATH,
        Flags::new(
            AccessFlags::Write,
            Some(CreateFlags::CREATE_EXCLUSIVE),
            None,
        ),
        Permissions::from_octal(0o600).ok_or(Kind::InvalidArgument)?,
    )
    .await?;
    let text = format_host_key(&seed);
    let mut bytes = text.as_bytes();
    while !bytes.is_empty() {
        let count = file.write(bytes).await?;
        bytes = &bytes[count..];
    }
    file.flush().await?;
    file.close(file_system).await?;
    file_system
        .rename_exclusive(task, &HOST_KEY_TEMPORARY_PATH, &HOST_KEY_PATH)
        .await?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Whether only `user` and root control a file or a directory.
fn is_controlled_by(statistics: &Statistics, user: UserIdentifier, kind: FileKind) -> bool {
    statistics.kind == kind
        && (statistics.user == user || statistics.user == UserIdentifier::ROOT)
        && statistics.permissions.as_u16() & 0o022 == 0
        && (kind != FileKind::File || statistics.size <= MAXIMUM_AUTHORIZED_KEYS_BYTES as u64)
}

/// Whether `public_key` opens the account of `user`.
///
/// Only the user and root can control the file and its directories. Each other
/// owner, permission or link is a refusal.
pub(crate) async fn is_authorized(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    public_key: &[u8; PUBLIC_KEY_BYTES],
) -> Result<bool> {
    let file_system = context.virtual_file_system;
    let home = file_system.get_user_home(user).await?;
    let mut path = String::from(home.as_str());
    let home_length = path.len();
    for (suffix, kind) in [
        ("", FileKind::Directory),
        (AUTHORIZED_KEYS[0], FileKind::Directory),
        (AUTHORIZED_KEYS[1], FileKind::File),
    ] {
        path.truncate(home_length);
        path.push_str(suffix);
        let statistics = file_system
            .get_link_statistics_for_task(task, &path.as_str())
            .await?;
        if !is_controlled_by(&statistics, user, kind) {
            xila::log::warning!(
                "SSH: the keys of user {} are refused: wrong kind, owner, permissions or size of ~{suffix}",
                user.as_u16()
            );
            return Ok(false);
        }
    }
    let flags = Flags::new(AccessFlags::Read, None, None);
    let mut file = File::open(file_system, task, path.as_str(), flags).await?;
    let content = read_controlled(&mut file, user).await;
    file.close(file_system).await?;
    Ok(content?.is_some_and(|content| {
        core::str::from_utf8(&content).is_ok_and(|content| contains_key(content, public_key))
    }))
}

/// Read the open file, if it is still the file of the check.
///
/// The user can put another file at the path between the check and the open.
async fn read_controlled(file: &mut File<'_>, user: UserIdentifier) -> Result<Option<Vec<u8>>> {
    let statistics = file.get_statistics().await?;
    if !is_controlled_by(&statistics, user, FileKind::File) {
        return Ok(None);
    }
    // One more byte shows a file that grows.
    let mut content = vec![0; statistics.size as usize + 1];
    let mut length = 0;
    while length < content.len() {
        match file.read(&mut content[length..]).await? {
            0 => {
                content.truncate(length);
                return Ok(Some(content));
            }
            count => length += count,
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    /// `ssh-keygen -t ed25519` made this key for the test, and `ssh-keygen -l`
    /// its fingerprint. No device uses it.
    const PUBLIC_KEY: &str = include_str!("../tests/data/test_key.pub");
    const FINGERPRINT: &str = include_str!("../tests/data/test_key.fingerprint");

    fn decode(text: &str) -> [u8; PUBLIC_KEY_BYTES] {
        let mut bits = 0u32;
        let mut count = 0;
        let mut bytes = Vec::new();
        for character in text.bytes() {
            let value = match character {
                b'A'..=b'Z' => character - b'A',
                b'a'..=b'z' => character - b'a' + 26,
                b'0'..=b'9' => character - b'0' + 52,
                b'+' => 62,
                _ => 63,
            };
            bits = bits << 6 | u32::from(value);
            count += 6;
            if count >= 8 {
                count -= 8;
                bytes.push((bits >> count) as u8);
            }
        }
        bytes[BLOB_BYTES - PUBLIC_KEY_BYTES..].try_into().unwrap()
    }

    fn test_key() -> [u8; PUBLIC_KEY_BYTES] {
        decode(PUBLIC_KEY.split(' ').nth(1).unwrap())
    }

    #[test]
    fn a_key_file_matches_only_whole_lines_without_options() {
        let key = test_key();
        assert!(contains_key(PUBLIC_KEY, &key));
        assert!(contains_key(&format!("# comment\n\n{PUBLIC_KEY}"), &key));
        assert!(!contains_key(&format!("#{PUBLIC_KEY}"), &key));
        assert!(!contains_key(&format!("restrict {PUBLIC_KEY}"), &key));
        let mut other = key;
        other[31] ^= 1;
        assert!(!contains_key(PUBLIC_KEY, &other));
        assert!(!contains_key("ssh-ed25519", &key));
        assert!(!contains_key("", &key));
    }

    #[test]
    fn the_fingerprint_is_the_one_of_the_clients() {
        assert_eq!(fingerprint(&test_key()), FINGERPRINT.trim_end());
    }

    #[test]
    fn a_host_key_file_is_read_again() {
        let seed = core::array::from_fn(|index| index as u8 * 7);
        let text = format_host_key(&seed);
        assert_eq!(parse_host_key(text.as_bytes()).unwrap().to_bytes(), seed);
        assert!(parse_host_key(b"").is_none());
        assert!(parse_host_key(&text.as_bytes()[..text.len() - 2]).is_none());
        assert!(parse_host_key(text.replace("ed25519", "ed448").as_bytes()).is_none());
        assert!(parse_host_key(text.replace('1', "g").as_bytes()).is_none());
    }
}
