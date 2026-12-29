use super::*;
use alloc::borrow::ToOwned;

const ROOT: UserIdentifier = UserIdentifier::ROOT;
const USER: UserIdentifier = UserIdentifier::new(1000);

fn check_line(line: &str, user: UserIdentifier, granted: bool) -> Result<()> {
    let arguments: Vec<String> = line.split(' ').map(ToOwned::to_owned).collect();
    let Some(crate::commands::Run::Account(command)) =
        crate::commands::Builtin::find(&arguments[0]).map(|builtin| builtin.run)
    else {
        panic!("{line} is not an account command");
    };
    check(command, &arguments, user, granted).map(|_| ())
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
    for line in [
        "passwd --password",
        "passwd --lock=yes alice",
        "passwd a b",
        "groups -n",
    ] {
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
fn options_have_a_letter_and_a_long_name() {
    let parse = |command, line: &str| {
        let arguments: Vec<String> = line.split(' ').map(ToOwned::to_owned).collect();
        Arguments::parse(command, &arguments)
    };
    for line in ["passwd -l alice", "passwd alice --lock"] {
        let arguments = parse(Command::Password, line).unwrap_or_else(|_| panic!("{line}"));
        assert_eq!(arguments.name.as_deref(), Some("alice"));
        assert!(arguments.has('l') && !arguments.has('S') && !arguments.sets_password());
    }
    // An option after `--` is a name.
    let arguments = parse(Command::Password, "passwd -- -l").unwrap_or_else(|_| panic!());
    assert_eq!(arguments.name.as_deref(), Some("-l"));
    for line in ["id -h", "id --help"] {
        let Err(Error::ArgumentParsing(help)) = parse(Command::Identity, line) else {
            panic!("{line}");
        };
        assert_eq!(help.to_string(), IDENTITY.help);
    }
    for syntax in [&PASSWORD, &IDENTITY, &GROUPS] {
        assert!(syntax.options.len() <= MAXIMUM_OPTIONS);
        for (letter, name) in syntax.options {
            assert!(syntax.help.contains(&format!("\n-{letter}, --{name} ")));
        }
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
