use super::*;
use alloc::borrow::ToOwned;

const ROOT: UserIdentifier = UserIdentifier::ROOT;
const USER: UserIdentifier = UserIdentifier::new(1000);

fn check_line(line: &str, user: UserIdentifier, granted: bool) -> Result<()> {
    let arguments: Vec<String> = line.split(' ').map(ToOwned::to_owned).collect();
    let Some(crate::commands::UserCommandKind::Account(command)) =
        crate::commands::resolve_user_command(&arguments[0])
    else {
        panic!("{line} is not an account command");
    };
    check(command, &arguments, user, granted)
}

#[test]
fn options_that_do_not_go_together_are_refused_with_the_usage() {
    for line in [
        "passwd -l",
        "passwd -S",
        "passwd -lS alice",
        "id -n",
        "id -ug",
    ] {
        let name = line.split(' ').next().unwrap();
        assert!(
            matches!(
                check_line(line, ROOT, false),
                Err(Error::InvalidArguments(text)) if text.contains(&format!("Usage: {name}"))
            ),
            "{line}"
        );
    }
    for line in ["passwd --password", "passwd a b"] {
        assert!(
            matches!(
                check_line(line, ROOT, false),
                Err(Error::InvalidArguments(_))
            ),
            "{line}"
        );
    }
}

#[test]
fn changes_need_root_and_queries_do_not() {
    for line in ["passwd alice", "passwd -S alice"] {
        assert!(check_line(line, ROOT, true).is_ok(), "{line}");
        let error = check_line(line, USER, false).unwrap_err();
        let name = line.split(' ').next().unwrap();
        assert!(matches!(&error, Error::AccountRootRequired(command) if command == name));
    }
    for line in ["id", "id -un alice", "groups", "groups alice"] {
        assert!(check_line(line, USER, false).is_ok(), "{line}");
        assert!(check_line(line, USER, true).is_ok(), "{line}");
    }
}

#[test]
fn only_the_caller_changes_the_own_password() {
    assert!(check_line("passwd", USER, false).is_ok());
    for (user, granted) in [(ROOT, false), (ROOT, true), (USER, true)] {
        assert!(matches!(
            check_line("passwd", user, granted),
            Err(Error::AccountNameRequired)
        ));
    }
}
