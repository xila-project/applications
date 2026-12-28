use super::*;
use alloc::{format, vec};
use core::cell::Cell;

std::thread_local! {
    /// Calls of [`wipe`] in this test.
    pub(crate) static WIPED_BUFFERS: Cell<usize> = const { Cell::new(0) };
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn parsing_defaults_to_root_and_keeps_the_command_literal() {
    let arguments = strings(&["package", "install", "-u", "x"]);
    assert_eq!(
        Request::parse(&arguments).unwrap(),
        Request {
            target: "root",
            command: &arguments[..],
        }
    );
}

#[test]
fn parsing_reads_the_target_user_and_the_end_of_options() {
    let arguments = strings(&["-u", "guest", "--", "-command"]);
    assert_eq!(
        Request::parse(&arguments).unwrap(),
        Request {
            target: "guest",
            command: &arguments[3..],
        }
    );
    let arguments = strings(&["--user", "guest", "identify"]);
    assert_eq!(Request::parse(&arguments).unwrap().target, "guest");
}

#[test]
fn parsing_rejects_a_missing_command_user_or_unknown_option() {
    for arguments in [
        strings(&[]),
        strings(&["-u"]),
        strings(&["-u", "guest"]),
        strings(&["-u", "", "identify"]),
        strings(&["--"]),
        strings(&["-s", "identify"]),
    ] {
        assert!(
            matches!(Request::parse(&arguments), Err(Error::SudoUsage)),
            "{arguments:?}"
        );
    }
}

#[test]
fn only_direct_entries_of_the_secure_path_are_allowed() {
    for (name, entry) in [
        ("package", Some("package")),
        ("/applications/executables/package", Some("package")),
        ("./package", None),
        ("executables/package", None),
        ("../applications/executables/package", None),
        ("/applications/executables/../../users/package", None),
        ("/applications/executables/sub/package", None),
        ("/applications/executables/", None),
        ("/applications/executables", None),
        ("/applications/executablesX/package", None),
        ("/users/administrator/package", None),
        (".", None),
        ("..", None),
        ("/applications/executables/..", None),
    ] {
        assert_eq!(secure_entry(name), entry, "{name}");
    }
}

#[test]
fn the_password_is_capped_without_reallocating() {
    let mut password = Password::new();
    let pointer = password.0.as_ptr();
    for _ in 0..MAXIMUM_PASSWORD_BYTES {
        assert!(password.push(0xFF));
    }
    assert!(!password.push(b'x'));
    assert_eq!(password.0.len(), MAXIMUM_PASSWORD_BYTES);
    assert_eq!(password.0.as_ptr(), pointer);
    // Not UTF-8, so it cannot match any account.
    assert_eq!(password.as_str(), None);
}

#[test]
fn the_audit_record_names_caller_target_command_and_outcome() {
    let command = strings(&["/applications/executables/package", "install", "a\"b"]);
    let record = AuditRecord {
        program: "sudo",
        caller: "administrator",
        caller_identifier: UserIdentifier::new(1000),
        target: "root",
        command: &command,
        outcome: Outcome::Completed(0),
    };
    assert_eq!(
        format!("{record}"),
        "sudo: caller \"administrator\" (1000), target \"root\", command \
         \"/applications/executables/package install a\\\"b\": ran, exit status 0"
    );
    for (outcome, text) in [
        (Outcome::NotAllowed, "refused, not in sudo"),
        (Outcome::WrongPassword, "refused, wrong password"),
        (
            Outcome::LockedOut(Duration::from_secs(30)),
            "refused, locked out for 30 more seconds",
        ),
        (Outcome::Aborted, "aborted during the password prompt"),
    ] {
        let record = AuditRecord { outcome, ..record };
        assert!(format!("{record}").ends_with(text), "{outcome:?}");
    }
}

#[test]
fn the_audit_record_escapes_the_fields_the_caller_chooses() {
    let command = strings(&["identify\nsudo: forged"]);
    let record = AuditRecord {
        program: "sudo",
        caller: "administrator\"",
        caller_identifier: UserIdentifier::new(1000),
        target: "root\n\u{1b}[2Jsudo: caller \"x\"",
        command: &command,
        outcome: Outcome::UnknownTargetUser,
    };
    let text = format!("{record}");
    assert!(!text.contains('\n'));
    assert!(!text.contains('\u{1b}'));
    assert_eq!(
        text,
        "sudo: caller \"administrator\\\"\" (1000), target \"root\\n\\u{1b}[2Jsudo: caller \\\"x\\\"\", \
         command \"identify\\nsudo: forged\": refused, unknown target user"
    );
}

#[test]
fn wiping_overwrites_the_whole_allocation() {
    let mut bytes = Vec::with_capacity(MAXIMUM_PASSWORD_BYTES);
    bytes.extend_from_slice(b"a longer secret");
    bytes.truncate(3);
    let capacity = bytes.capacity();
    wipe(&mut bytes);
    assert!(bytes.is_empty());
    assert_eq!(bytes.capacity(), capacity);
    // SAFETY: the allocation is still owned by `bytes` and every byte of it
    // was just written.
    let written = unsafe { core::slice::from_raw_parts(bytes.as_ptr(), capacity) };
    assert_eq!(written, vec![0; capacity].as_slice());
}
