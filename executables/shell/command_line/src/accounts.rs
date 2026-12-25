//! The account commands `passwd`, `id` and `groups`. Built with the
//! `account-commands` feature (documentation/decisions/0089).
//!
//! The shell runs them itself, as it runs `sudo`: they read passwords with the
//! prompt of `sudo`, and `sudo` runs them with the identity of its target. The
//! arguments, the identity and the names are checked before any prompt. Each
//! change runs in a short-lived task with the root identity.

use crate::{
    Error, Result, Shell,
    commands::BUILTINS,
    execution::write_all,
    sudo::{AuditRecord, Outcome, Password, write_to_log},
};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};
use getargs_derive::GetArgs;
use xila::{
    authentication::{self, management},
    internationalization::t,
    users::{self, GroupIdentifier, UserIdentifier},
};

#[derive(Clone, Copy)]
pub enum Command {
    Password,
    Identity,
    Groups,
}

#[derive(GetArgs)]
#[command(
    name = "passwd",
    about = "Change your password, or the password of the account NAME. Use sudo for another account and for the options."
)]
pub(crate) struct PasswordArguments<'a> {
    name: Option<&'a str>,
    /// Disable the login and discard the password.
    #[arg(short = 'l', long = "lock")]
    lock: bool,
    /// Print the state: P (password), NP (no password) or L (login disabled).
    #[arg(short = 'S', long = "status")]
    status: bool,
}

#[derive(GetArgs)]
#[command(
    name = "id",
    about = "Print the identifiers of the account NAME, or yours."
)]
pub(crate) struct IdentityArguments<'a> {
    name: Option<&'a str>,
    /// Print only the user identifier.
    #[arg(short = 'u', long = "user")]
    user: bool,
    /// Print only the identifier of the primary group.
    #[arg(short = 'g', long = "group")]
    group: bool,
    /// Print only the identifiers of all groups.
    #[arg(short = 'G', long = "groups")]
    groups: bool,
    /// With -u, -g or -G, print names.
    #[arg(short = 'n', long = "name")]
    names: bool,
}

#[derive(GetArgs)]
#[command(
    name = "groups",
    about = "Print the groups of the account NAME, or yours."
)]
pub(crate) struct GroupsArguments<'a> {
    name: Option<&'a str>,
}

/// The parsed arguments of a command.
enum Arguments<'a> {
    Password(PasswordArguments<'a>),
    Identity(IdentityArguments<'a>),
    Groups(GroupsArguments<'a>),
}

impl<'a> Arguments<'a> {
    /// Parse `arguments`, which start with the name of the command.
    fn parse(
        command: Command,
        arguments: &'a [String],
    ) -> core::result::Result<Self, getargs_derive::Error<'a>> {
        let options = &mut getargs::Options::new(arguments[1..].iter().map(String::as_str));
        Ok(match command {
            Command::Password => Self::Password(PasswordArguments::parse(options)?),
            Command::Identity => Self::Identity(IdentityArguments::parse(options)?),
            Command::Groups => Self::Groups(GroupsArguments::parse(options)?),
        })
    }

    /// Whether the options go together.
    fn is_consistent(&self) -> bool {
        match self {
            Self::Password(arguments) => {
                !(arguments.lock && arguments.status)
                    && (arguments.name.is_some() || !(arguments.lock || arguments.status))
            }
            Self::Identity(arguments) => {
                let selected = [arguments.user, arguments.group, arguments.groups];
                let count = selected.iter().filter(|selected| **selected).count();
                count == 1 || (count == 0 && !arguments.names)
            }
            _ => true,
        }
    }

    /// `passwd` without a name: the caller changes their own password.
    fn is_own_password(&self) -> bool {
        matches!(self, Self::Password(arguments) if arguments.name.is_none())
    }

    fn sets_password(&self) -> bool {
        matches!(self, Self::Password(arguments) if !arguments.lock && !arguments.status)
    }

    /// Refuse a name that Core would refuse after the password prompt.
    fn check_names(&self, users: &users::Manager) -> authentication::Result<()> {
        if let Self::Password(PasswordArguments {
            name: Some(name), ..
        }) = self
        {
            // Root has no account record.
            if find_account(users, name)? == UserIdentifier::ROOT {
                return Err(authentication::Error::UnknownAccount);
            }
        }
        Ok(())
    }

    /// Do the change as root. Return the text to print.
    async fn apply(
        self,
        context: &authentication::Context<'_>,
        password: &str,
    ) -> authentication::Result<String> {
        match self {
            Self::Password(PasswordArguments { name, lock, status }) => {
                let name = name.unwrap_or_default();
                if status {
                    return password_state(context, name).await;
                } else if lock {
                    management::disable_login(context, name).await?;
                } else {
                    management::set_password(context, name, password).await?;
                }
            }
            // These commands read only memory and need no root task.
            Self::Identity(_) | Self::Groups(_) => {}
        }
        Ok(String::new())
    }
}

fn find_account(users: &users::Manager, name: &str) -> authentication::Result<UserIdentifier> {
    users
        .get_user_identifier(name)
        .map_err(|_| authentication::Error::UnknownAccount)
}

async fn password_state(
    context: &authentication::Context<'_>,
    name: &str,
) -> authentication::Result<String> {
    let accounts = management::list_accounts(context).await?;
    let account = accounts
        .iter()
        .find(|account| account.name == name)
        .ok_or(authentication::Error::UnknownAccount)?;
    let state = match (account.login_disabled, account.password_set) {
        (true, _) => "L",
        (false, true) => "P",
        (false, false) => "NP",
    };
    Ok(format!("{name} {state}\n"))
}

/// The output of `id`. `user` is the user that runs the command.
fn identity(
    users: &users::Manager,
    arguments: &IdentityArguments<'_>,
    user: UserIdentifier,
) -> authentication::Result<String> {
    let user = match arguments.name {
        Some(name) => find_account(users, name)?,
        None => user,
    };
    let unknown = |_| authentication::Error::UnknownAccount;
    let user_name = users.get_user_name(user).map_err(unknown)?;
    let primary = users.get_user_primary_group(user).map_err(unknown)?;
    let mut groups = users.get_user_groups(user).map_err(unknown)?;
    groups.remove(&primary);
    let describe = |identifier: u16, name: &str| {
        if arguments.names {
            name.to_string()
        } else if arguments.user || arguments.group || arguments.groups {
            identifier.to_string()
        } else {
            format!("{identifier}({name})")
        }
    };
    let user = describe(user.as_u16(), &user_name);
    // The primary group is first, as on Linux.
    let groups: Vec<String> = core::iter::once(primary)
        .chain(groups)
        .map(|group| {
            let name = users.get_group_name(group).unwrap_or_default();
            describe(group.as_u16(), &name)
        })
        .collect();
    let mut output = if arguments.user {
        user
    } else if arguments.group {
        groups[0].clone()
    } else if arguments.groups {
        groups.join(" ")
    } else {
        format!("uid={user} gid={} groups={}", groups[0], groups.join(","))
    };
    output.push('\n');
    Ok(output)
}

/// Check the arguments of `command` and that `user` may run it, before any
/// prompt. `granted` tells that `sudo` gave this identity. The person at the
/// terminal is then another user, who cannot change "their own" password.
pub(crate) fn check(
    command: Command,
    arguments: &[String],
    user: UserIdentifier,
    granted: bool,
) -> Result<()> {
    let parsed = Arguments::parse(command, arguments)
        // The error borrows the arguments.
        .map_err(|error| Error::InvalidArguments(Error::ArgumentParsing(error).to_string()))?;
    if !parsed.is_consistent() {
        let help = BUILTINS.iter().find(|entry| entry.0 == arguments[0]);
        let help = help.map_or("", |entry| entry.2);
        return Err(Error::InvalidArguments(help.to_string()));
    }
    if parsed.is_own_password() {
        if granted || user == UserIdentifier::ROOT {
            return Err(Error::AccountNameRequired);
        }
    } else if user != UserIdentifier::ROOT
        && !matches!(parsed, Arguments::Identity(_) | Arguments::Groups(_))
    {
        return Err(Error::AccountRootRequired(arguments[0].clone()));
    }
    Ok(())
}

impl Shell {
    /// Run an account command without `sudo`.
    pub(crate) async fn account_command(
        &mut self,
        command: Command,
        arguments: &[String],
    ) -> Result<()> {
        if let Err(error) = Arguments::parse(command, arguments)
            && error.is_help()
        {
            return write_all(self.standard.out(), format!("{error}\n").as_bytes()).await;
        }
        let user = self
            .context
            .task_manager
            .get_user(self.task)
            .map_err(Error::FailedToGetTaskUser)?;
        check(command, arguments, user, false)?;
        let mut refusal = None;
        let result = self
            .run_account_command(command, arguments, user, &mut refusal)
            .await;
        if !matches!(command, Command::Identity | Command::Groups) {
            let users = self.context.users_manager;
            let caller = users.get_user_name(user).unwrap_or_default();
            // Of the arguments, only the name of an account goes to the log: a
            // user can type a password there by mistake.
            let target = arguments[1..]
                .iter()
                .find(|name| users.get_user_identifier(name).is_ok())
                .map_or("", String::as_str);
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
        command: Command,
        arguments: &[String],
        user: UserIdentifier,
        refusal: &mut Option<Outcome>,
    ) -> Result<()> {
        let users = self.context.users_manager;
        let parsed = Arguments::parse(command, arguments)
            .map_err(|error| Error::InvalidArguments(error.to_string()))?;
        parsed
            .check_names(users)
            .map_err(Error::AccountChangeFailed)?;
        let sets_password = parsed.sets_password();
        let output = match &parsed {
            Arguments::Identity(arguments) => identity(users, arguments, user),
            Arguments::Groups(arguments) => {
                let query = IdentityArguments {
                    name: arguments.name,
                    user: false,
                    group: false,
                    groups: true,
                    names: true,
                };
                let prefix = arguments.name.map(|name| format!("{name} : "));
                identity(users, &query, user).map(|groups| prefix.unwrap_or_default() + &groups)
            }
            _ => {
                let own_name = if parsed.is_own_password() {
                    let name = users
                        .get_user_name(user)
                        .map_err(|_| authentication::Error::UnknownAccount)
                        .map_err(Error::AccountChangeFailed)?;
                    self.authenticate_caller(
                        user,
                        &name,
                        t!("authentication.prompts.current_password"),
                    )
                    .await
                    .inspect_err(|(outcome, _)| *refusal = Some(*outcome))
                    .map_err(|(_, error)| error)?;
                    Some(name)
                } else {
                    None
                };
                let password = if sets_password {
                    self.read_new_account_password().await?
                } else {
                    Password::with_capacity(0)
                };
                self.change_as_root(command, arguments.to_vec(), own_name, password)
                    .await?
            }
        };
        let mut output = output.map_err(Error::AccountChangeFailed)?;
        if sets_password {
            output = format!("{}\n", t!("authentication.password_changed"));
        }
        write_all(self.standard.out(), output.as_bytes()).await
    }

    /// Read a new password two times from a terminal with echo off.
    async fn read_new_account_password(&mut self) -> Result<Password> {
        let mut password = Password::new();
        self.read_password(t!("authentication.prompts.new_password"), &mut password)
            .await?;
        if password.as_bytes().is_empty() {
            return Err(Error::AccountChangeFailed(
                authentication::Error::EmptyPassword,
            ));
        }
        let mut confirmation = Password::new();
        let prompt = t!("authentication.prompts.confirm_password");
        self.read_password(prompt, &mut confirmation).await?;
        if password.as_bytes() != confirmation.as_bytes() {
            return Err(Error::PasswordsDoNotMatch);
        }
        Ok(password)
    }

    /// Do the change in a task of its own with the root identity, and wait for
    /// it. The Shell's task keeps its identity. `own_name` is the caller of
    /// `passwd` without a name.
    async fn change_as_root(
        &self,
        command: Command,
        arguments: Vec<String>,
        own_name: Option<String>,
        password: Password,
    ) -> Result<authentication::Result<String>> {
        let context = self.context;
        let task_manager = context.task_manager;
        let (handle, _) = task_manager
            .spawn(self.task, "Shell accounts", None, move |task| async move {
                task_manager
                    .set_user(task, UserIdentifier::ROOT)
                    .and_then(|()| task_manager.set_group(task, GroupIdentifier::ROOT))
                    .map_err(Error::FailedToSetTaskUser)?;
                let context = authentication::Context {
                    virtual_file_system: context.virtual_file_system,
                    task_manager,
                    users_manager: context.users_manager,
                    task,
                };
                // Login accepts only UTF-8.
                let Some(password) = password.as_str() else {
                    return Ok(Err(authentication::Error::InvalidPassword));
                };
                if let Some(name) = own_name {
                    // Core issue 1525: check the current password and change it
                    // in one operation, when Core has one.
                    let change =
                        authentication::user::change_user_password(&context, &name, password);
                    return Ok(change.await.map(|()| String::new()));
                }
                let arguments = Arguments::parse(command, &arguments)
                    .map_err(|error| Error::InvalidArguments(error.to_string()))?;
                Ok(arguments.apply(&context, password).await)
            })
            .await
            .map_err(|_| Error::FailedToExecuteCommand)?;
        handle.join().await
    }
}

#[cfg(test)]
#[path = "accounts_tests.rs"]
mod tests;
