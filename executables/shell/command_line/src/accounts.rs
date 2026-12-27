//! The account commands `passwd`, `id` and `groups`
//! (documentation/decisions/0089). Built with the `account-commands` feature.
//!
//! The shell runs them itself, as it runs `sudo`: they read passwords with the
//! prompt of `sudo`, and `sudo` runs them with the identity of its target. The
//! arguments, the identity and the names are checked before any prompt. Each
//! change runs in a short-lived task with the root identity.
//!
//! To save flash memory, one table and one parser serve all commands, and all
//! changes use the root task that `sudo` uses to check a password.

use crate::{
    Error, Result, Shell,
    execution::write_all,
    sudo::{AuditRecord, Outcome, Password, RootOperation, RootOutput, write_to_log},
};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt::Write;
use getargs::Arg;
use xila::{
    authentication::{self, management, user::read_user_file},
    executable::ExecutableContext,
    internationalization::t,
    users::{self, GroupIdentifier, UserIdentifier},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Password,
    Identity,
    Groups,
}

/// The arguments that a command accepts, besides `-h` and one name.
pub(crate) struct Syntax {
    pub(crate) help: &'static str,
    /// The letter and the long name of each option.
    options: &'static [(char, &'static str)],
}

pub(crate) const PASSWORD: Syntax = Syntax {
    help: "Usage: passwd [-l | -S] [NAME]\nChange your password, or with sudo the password of the account NAME.\n-l, --lock    Disable the login and discard the password.\n-S, --status  Print P (password), NP (no password) or L (login disabled).",
    options: &[('l', "lock"), ('S', "status")],
};

pub(crate) const IDENTITY: Syntax = Syntax {
    help: "Usage: id [-u | -g | -G] [-n] [NAME]\nPrint the identifiers of the account NAME, or yours.\n-u, --user    Print only the user identifier.\n-g, --group   Print only the identifier of the primary group.\n-G, --groups  Print only the identifiers of all groups.\n-n, --name    With -u, -g or -G, print names.",
    options: &[
        ('u', "user"),
        ('g', "group"),
        ('G', "groups"),
        ('n', "name"),
    ],
};

pub(crate) const GROUPS: Syntax = Syntax {
    help: "Usage: groups [NAME]\nPrint the groups of the account NAME, or yours.",
    options: &[],
};

/// The largest number of options of a command.
const MAXIMUM_OPTIONS: usize = 4;

/// The checked arguments of a command.
pub(crate) struct Arguments {
    command: Command,
    name: Option<String>,
    /// Whether each option of the syntax is present.
    options: [bool; MAXIMUM_OPTIONS],
}

impl Command {
    const fn syntax(self) -> &'static Syntax {
        match self {
            Self::Password => &PASSWORD,
            Self::Identity => &IDENTITY,
            Self::Groups => &GROUPS,
        }
    }
}

impl Arguments {
    /// Parse `arguments`, which start with the name of the command. Each error
    /// has the usage as its text.
    fn parse(command: Command, arguments: &[String]) -> Result<Self> {
        let syntax = command.syntax();
        let usage = || Error::InvalidArguments(syntax.help.to_string());
        let mut parsed = Self {
            command,
            name: None,
            options: [false; MAXIMUM_OPTIONS],
        };
        let mut options = getargs::Options::new(arguments[1..].iter().map(String::as_str));
        while let Some(argument) = options.next_arg().map_err(|_| usage())? {
            let index = match argument {
                Arg::Positional(name) if parsed.name.is_none() => {
                    parsed.name = Some(name.to_string());
                    continue;
                }
                Arg::Positional(_) => None,
                Arg::Short('h') | Arg::Long("help") => {
                    return Err(getargs_derive::Error::Help(syntax.help).into());
                }
                Arg::Short(letter) => syntax.options.iter().position(|entry| entry.0 == letter),
                Arg::Long(name) => syntax.options.iter().position(|entry| entry.1 == name),
            };
            parsed.options[index.ok_or_else(usage)?] = true;
        }
        if parsed.is_consistent() {
            Ok(parsed)
        } else {
            Err(usage())
        }
    }

    /// Whether the option with this letter is present.
    fn has(&self, letter: char) -> bool {
        let options = self.command.syntax().options.iter();
        options
            .zip(self.options)
            .any(|(entry, present)| present && entry.0 == letter)
    }

    /// Whether the options go together.
    fn is_consistent(&self) -> bool {
        match self.command {
            Command::Password => {
                let (lock, status) = (self.has('l'), self.has('S'));
                !(lock && status) && (self.name.is_some() || !(lock || status))
            }
            Command::Identity => {
                let count = ['u', 'g', 'G'].iter().filter(|option| self.has(**option));
                match count.count() {
                    0 => !self.has('n'),
                    count => count == 1,
                }
            }
            Command::Groups => true,
        }
    }

    /// `passwd` without a name: the caller changes their own password.
    fn is_own_password(&self) -> bool {
        self.command == Command::Password && self.name.is_none()
    }

    fn sets_password(&self) -> bool {
        self.command == Command::Password && !self.has('l') && !self.has('S')
    }

    /// Refuse what Core would refuse after the password prompt.
    fn check_names(&self, context: &ExecutableContext) -> Result<()> {
        if self.command == Command::Password
            && let Some(name) = &self.name
        {
            find_stored_account(context.users_manager, name).map_err(Error::AccountChangeFailed)?;
        }
        Ok(())
    }

    /// Do the change as root. Return the text to print. `current` is the caller
    /// who changes their own password, and the current password that they gave.
    pub(crate) async fn apply(
        self,
        context: &authentication::Context<'_>,
        current: Option<(UserIdentifier, Password)>,
        password: &Password,
    ) -> authentication::Result<String> {
        // `read_new_account_password` refuses text that is not UTF-8, and Core
        // refuses an empty password.
        let password = password.as_str().unwrap_or_default();
        if let Some((user, current)) = current {
            // Core refuses an empty current password.
            let current = current.as_str().unwrap_or_default();
            authentication::user::verify_and_change_user_password(context, user, current, password)
                .await?;
            return Ok(String::new());
        }
        let name = self.name.as_deref().unwrap_or_default();
        if self.has('S') {
            return password_state(context, name).await;
        } else if self.has('l') {
            management::disable_login(context, name).await?;
        } else {
            management::set_password(context, name, password).await?;
        }
        Ok(String::new())
    }
}

fn find_account(users: &users::Manager, name: &str) -> authentication::Result<UserIdentifier> {
    users
        .get_user_identifier(name)
        .map_err(|_| authentication::Error::UnknownAccount)
}

/// Find an account that Core can change. Root has no account record.
fn find_stored_account(
    users: &users::Manager,
    name: &str,
) -> authentication::Result<UserIdentifier> {
    find_account(users, name).and_then(|user| match user {
        UserIdentifier::ROOT => Err(authentication::Error::UnknownAccount),
        user => Ok(user),
    })
}

/// Read one record. `management::list_accounts` would read all of them.
async fn password_state(
    context: &authentication::Context<'_>,
    name: &str,
) -> authentication::Result<String> {
    let user = read_user_file(context, &mut Vec::new(), name).await?;
    let state = if user.is_login_disabled() {
        "L"
    } else if user.has_no_password() {
        "NP"
    } else {
        "P"
    };
    Ok(format!("{name} {state}\n"))
}

/// The groups of `user` without `primary`, in ascending order.
///
/// `users::Manager::get_user_groups` would link the code of a tree of groups.
fn supplementary_groups(
    users: &users::Manager,
    user: UserIdentifier,
    primary: GroupIdentifier,
) -> impl Iterator<Item = GroupIdentifier> {
    let groups = users.get_groups().into_iter();
    groups.filter(move |group| *group != primary && users.is_in_group(user, *group))
}

/// The output of `id` and `groups`. `user` is the user that runs the command.
fn identity(
    users: &users::Manager,
    arguments: &Arguments,
    user: UserIdentifier,
) -> authentication::Result<String> {
    let mut output = String::new();
    let list_groups = arguments.command == Command::Groups;
    let user = match &arguments.name {
        Some(name) => {
            if list_groups {
                output = format!("{name} : ");
            }
            find_account(users, name)?
        }
        None => user,
    };
    let primary = users
        .get_user_primary_group(user)
        .map_err(|_| authentication::Error::UnknownAccount)?;

    let names = list_groups || arguments.has('n');
    let only_groups = list_groups || arguments.has('G');
    let (only_user, only_group) = (arguments.has('u'), arguments.has('g'));
    let all = !(only_user || only_group || only_groups);
    let mut write = |label: &str, identifier: u16, name: users::Result<String>| {
        let name = name.unwrap_or_default();
        // Writing to a `String` does not fail.
        let _ = if all {
            write!(output, "{label}{identifier}({name})")
        } else if names {
            write!(output, "{label}{name}")
        } else {
            write!(output, "{label}{identifier}")
        };
    };
    if all || only_user {
        let label = if all { "uid=" } else { "" };
        write(label, user.as_u16(), users.get_user_name(user));
    }
    if all || only_group {
        let label = if all { " gid=" } else { "" };
        write(label, primary.as_u16(), users.get_group_name(primary));
    }
    if all || only_groups {
        let (mut label, separator) = if all { (" groups=", ",") } else { ("", " ") };
        // The primary group is first, as on Linux.
        for group in core::iter::once(primary).chain(supplementary_groups(users, user, primary)) {
            write(label, group.as_u16(), users.get_group_name(group));
            label = separator;
        }
    }
    output.push('\n');
    Ok(output)
}

/// Parse and check the arguments of `command` and that `user` may run it, before
/// any prompt. `granted` tells that `sudo` gave this identity. The person at the
/// terminal is then another user, who cannot change "their own" password.
pub(crate) fn check(
    command: Command,
    arguments: &[String],
    user: UserIdentifier,
    granted: bool,
) -> Result<Arguments> {
    let parsed = Arguments::parse(command, arguments)?;
    if parsed.is_own_password() {
        if granted || user == UserIdentifier::ROOT {
            return Err(Error::AccountNameRequired);
        }
    } else if user != UserIdentifier::ROOT
        && !matches!(command, Command::Identity | Command::Groups)
    {
        return Err(Error::AccountRootRequired(arguments[0].clone()));
    }
    Ok(parsed)
}

impl Shell {
    /// Run an account command without `sudo`.
    pub(crate) async fn account_command(
        &mut self,
        command: Command,
        arguments: &[String],
    ) -> Result<()> {
        let user = self
            .context
            .task_manager
            .get_user(self.task)
            .map_err(Error::FailedToGetTaskUser)?;
        let parsed = match check(command, arguments, user, false) {
            Err(Error::ArgumentParsing(help)) => {
                return write_all(self.standard.out(), format!("{help}\n").as_bytes()).await;
            }
            parsed => parsed?,
        };
        // Of the arguments, only the name of an account goes to the log: a user
        // can type a password there by mistake.
        let users = self.context.users_manager;
        let target = arguments[1..]
            .iter()
            .find(|name| users.get_user_identifier(name).is_ok())
            .map_or("", String::as_str);
        let mut refusal = None;
        let result = self.run_account_command(parsed, user, &mut refusal).await;
        if !matches!(command, Command::Identity | Command::Groups) {
            let caller = users.get_user_name(user).unwrap_or_default();
            let status = result.as_ref().map_or_else(Error::command_status, |()| 0);
            write_to_log(&AuditRecord {
                program: &arguments[0],
                caller: &caller,
                caller_identifier: user,
                target,
                command: &arguments[..1],
                outcome: refusal.unwrap_or(Outcome::Completed(status)),
            });
        }
        result
    }

    /// Run an account command as `user`, after [`check`]. `refusal` gets the
    /// outcome of a failed check of the current password, for the log.
    pub(crate) async fn run_account_command(
        &mut self,
        arguments: Arguments,
        user: UserIdentifier,
        refusal: &mut Option<Outcome>,
    ) -> Result<()> {
        arguments.check_names(self.context)?;
        let users = self.context.users_manager;
        let sets_password = arguments.sets_password();
        let output = if matches!(arguments.command, Command::Identity | Command::Groups) {
            identity(users, &arguments, user).map_err(Error::AccountChangeFailed)?
        } else {
            let is_own_password = arguments.is_own_password();
            let mut refuse = |(outcome, error)| {
                *refusal = Some(outcome);
                error
            };
            let mut current = None;
            if is_own_password {
                // A locked account gets no prompt. The reservation ends here,
                // so that it is not held while the user types.
                drop(self.start_attempt(user).map_err(&mut refuse)?);
                let prompt = t!("authentication.prompts.current_password");
                let answer = self.read_caller_password(prompt).await;
                current = Some((user, answer.map_err(&mut refuse)?));
            }
            let password = if sets_password {
                self.read_new_account_password().await?
            } else {
                Password::with_capacity(0)
            };
            let mut attempt = None;
            if is_own_password {
                let reserved = self.start_attempt(user).map_err(&mut refuse)?;
                // Counted before the check, and cleared only by a success.
                reserved.record_failure(self.context.time_manager.monotonic_now());
                attempt = Some(reserved);
            }
            let operation = RootOperation::Account {
                arguments,
                current,
                password,
            };
            let result = self.run_as_root(operation).await;
            if let (Some(attempt), Some(Ok(_) | Err(authentication::Error::PasswordNotSet))) =
                (&attempt, &result)
            {
                attempt.record_success();
            }
            match result {
                Some(Ok(RootOutput::Text(_))) if sets_password => {
                    format!("{}\n", t!("authentication.password_changed"))
                }
                Some(Ok(RootOutput::Text(text))) => text,
                Some(Err(error @ authentication::Error::InvalidPassword)) => {
                    *refusal = Some(Outcome::WrongPassword);
                    return Err(Error::AuthenticationFailed(error));
                }
                Some(Err(error)) => return Err(Error::AccountChangeFailed(error)),
                Some(Ok(RootOutput::User(_))) | None => return Err(Error::FailedToExecuteCommand),
            }
        };
        write_all(self.standard.out(), output.as_bytes()).await
    }

    /// Read a new password two times from a terminal with echo off.
    async fn read_new_account_password(&mut self) -> Result<Password> {
        let mut password = Password::new();
        let mut confirmation = Password::new();
        let prompt = t!("authentication.prompts.new_password");
        self.read_password(prompt, &mut password).await?;
        if password.as_bytes().is_empty() {
            return Err(Error::AccountChangeFailed(
                authentication::Error::EmptyPassword,
            ));
        }
        let prompt = t!("authentication.prompts.confirm_password");
        self.read_password(prompt, &mut confirmation).await?;
        if password.as_bytes() != confirmation.as_bytes() {
            return Err(Error::PasswordsDoNotMatch);
        }
        // Login accepts only UTF-8.
        match password.as_str() {
            Some(_) => Ok(password),
            None => Err(Error::InvalidUtf8Input),
        }
    }
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
