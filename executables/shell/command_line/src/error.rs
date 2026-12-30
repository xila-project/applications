use core::fmt::Display;
use core::num::{NonZeroU16, NonZeroUsize};

use alloc::fmt;
use xila::{authentication, internationalization::t, lifecycle, task};

pub type Result<T, E = Error<'static>> = core::result::Result<T, E>;

#[derive(Debug, Clone)]
#[repr(u16)]
pub enum Error<'a> {
    AuthenticationFailed(authentication::Error) = 1,
    FailedToSetTaskUser(task::Error),
    FailedToSetEnvironmentVariable(task::Error),
    FailedToSetCurrentDirectory(task::Error),
    FailedToRemoveEnvironmentVariable(task::Error),
    FailedToReadEnvironmentVariable(task::Error),
    FailedToTokenizeCommandLine,
    MissingFileNameAfterRedirectOut,
    MissingFileNameAfterRedirectIn,
    MissingCommand,
    CommandNotFound,
    FailedToGetTaskIdentifier,
    InvalidPath,
    FailedToGetPath,
    FailedToExecuteCommand,
    FailedToJoinTask,
    InvalidNumberOfArguments,
    FailedToJoinPath,
    FailedToCreateDirectory(xila::io_error::Kind),
    FailedToRemoveDirectory(xila::io_error::Kind),
    FailedToOpenDirectory(xila::io_error::Kind),
    FailedToOpenFile(xila::io_error::Kind),
    FailedToReadFile(xila::io_error::Kind),
    RequiresValue,
    DoesNotRequireValue,
    ArgumentParsing(getargs_derive::Error<'a>),
    InvalidArgument,
    MissingPositionalArgument(&'static str),
    InvalidOption,
    FailedToGetMetadata(xila::io_error::Kind),
    FailedToReadDirectoryEntry(xila::io_error::Kind),
    #[cfg(feature = "network")]
    FailedToResolve(xila::io_error::ResolveError),
    #[cfg(feature = "network")]
    FailedToCreateSocket(xila::io_error::Kind),
    Format,
    InvalidSleepDuration,
    /// The value is neither a valid POSIX TZ string nor a zone name of the build.
    InvalidTimeZoneSetting,
    FailedToSetTimeZone(xila::io_error::Kind),
    #[cfg(feature = "time-zone-command")]
    TimeZoneRequiresRoot,
    /// `sudo -u USER time_zone VALUE` where USER is not root.
    #[cfg(feature = "time-zone-command")]
    TimeZoneTargetNotRoot,
    /// Arguments of `sudo time_zone` or of an account command that failed the
    /// check before the prompt. The text is already rendered, because the parse
    /// error borrows the arguments.
    #[cfg(any(feature = "time-zone-command", feature = "account-commands"))]
    InvalidArguments(alloc::string::String),
    FailedToSetPermissions(xila::io_error::Kind),
    FailedToGetTaskUser(task::Error),
    ExitStatus(NonZeroUsize),
    Syntax(crate::tokenizer::SyntaxError),
    FailedToWriteFile(xila::io_error::Kind),
    LineTooLong,
    /// A login line that is not UTF-8 text.
    InvalidUtf8Input,
    FailedToRename(xila::io_error::Kind),
    FailedToCreateSymbolicLink(xila::io_error::Kind),
    FailedToReadSymbolicLink(xila::io_error::Kind),
    Lifecycle(lifecycle::Error),
    /// Standard input supports terminal attributes but echo could not be
    /// turned off, so the password is not read and the login session ends.
    FailedToHidePassword(xila::io_error::Kind),
    /// Echo stays off after the password was read.
    FailedToRestoreTerminalEcho(xila::io_error::Kind),
    #[cfg(feature = "network")]
    NetworkUnavailable,
    /// `sudo` was given no command, an unknown option or `-u` without a user.
    SudoUsage,
    /// The caller is not a member of the sudo group.
    SudoNotAllowed,
    SudoUnknownUser(alloc::string::String),
    /// `sudo` runs external commands and the `time_zone` built-in only.
    SudoBuiltIn(alloc::string::String),
    /// Too many failed attempts: the caller must wait this many seconds.
    SudoLockedOut(u64),
    /// Standard input ended or the task was asked to stop during the prompt.
    SudoAborted,
    SudoFailedToExecute(xila::executable::Error),
    /// The command is neither a name nor an absolute path of an entry of the
    /// secure path.
    SudoCommandNotAllowed(alloc::string::String),
    /// Another `sudo` attempt of the same user is in progress.
    SudoBusy,
    /// Standard input cannot turn echo off, or echo stayed on, so the
    /// password is not prompted for.
    SudoEchoNotSuppressed(xila::io_error::Kind),
    /// The password line is longer than the maximum; it was read to its end.
    SudoPasswordTooLong,
    /// The argument is not an ISO 8601 UTC date and time.
    #[cfg(feature = "time-commands")]
    InvalidDateTime,
    /// The given time is earlier than the build date of this firmware.
    #[cfg(feature = "time-commands")]
    BeforeBuildDate,
    /// The command is reserved to the root user.
    #[cfg(any(
        feature = "time-commands",
        feature = "factory-reset",
        feature = "static-address"
    ))]
    NotRoot,
    /// `TZ` is set but is not a valid POSIX time zone rule string.
    #[cfg(feature = "time-commands")]
    InvalidTimeZone(xila::time_zone::ParseError),
    /// The real-time clock holds no valid time.
    #[cfg(feature = "time-commands")]
    RealTimeClockNotValid,
    /// Unknown subcommand of a command that takes one.
    #[cfg(any(feature = "time-commands", feature = "gpio-command"))]
    InvalidSubcommand(&'static str),
    /// A control command on a device node failed.
    #[cfg(any(
        feature = "time-commands",
        feature = "log-command",
        feature = "gpio-command",
        feature = "static-address"
    ))]
    FailedToControlDevice(xila::io_error::Kind),
    /// The time manager could not serve the request.
    #[cfg(feature = "time-commands")]
    Time(xila::time::Error),
    /// The privileged manual UTC set failed.
    #[cfg(feature = "time-commands")]
    ManualTime(xila::time::manual::ManualError),
    /// The new password and its confirmation are different.
    PasswordsDoNotMatch,
    /// A command was found, but the user may not execute it.
    PermissionDenied,
    NotExecutable,
    CommandFailedToStart(xila::executable::Error),
    /// A `wifi` action failed.
    #[cfg(feature = "wifi-command")]
    Wifi(crate::commands::wifi::WifiError),
    /// An `ip address set` or `ip address dhcp` action failed.
    #[cfg(feature = "static-address")]
    StaticAddress(crate::commands::ip::StaticAddressError),
    /// An `mqtt` action failed.
    #[cfg(feature = "mqtt-command")]
    Mqtt(crate::commands::mqtt::MqttError),
    /// `reset --factory` stopped before it completed. Run it again to finish.
    #[cfg(feature = "factory-reset")]
    FactoryReset(authentication::Error),
    #[cfg(feature = "factory-reset")]
    FactoryResetUsage,
    #[cfg(feature = "factory-reset")]
    FactoryResetTerminalRequired,
    #[cfg(feature = "factory-reset")]
    FactoryResetRestartUnavailable,
    #[cfg(feature = "factory-reset")]
    FactoryResetRestartFailed(lifecycle::Error),
    /// A crash report command failed.
    #[cfg(feature = "crash-command")]
    CrashReports(xila::io_error::Kind),
    #[cfg(feature = "process-control")]
    FailedToStopTask(task::Error),
    AuthenticationWait,
    /// A host sent this `Hello` frame at a login prompt.
    #[cfg(feature = "console-management")]
    ConsoleManagement(alloc::string::String),
    /// An account command failed in Core.
    #[cfg(feature = "account-commands")]
    AccountChangeFailed(authentication::Error),
    /// This account command needs root.
    #[cfg(feature = "account-commands")]
    AccountRootRequired(alloc::string::String),
    /// `passwd` without a name, run by root or by `sudo`.
    #[cfg(feature = "account-commands")]
    AccountNameRequired,
}

impl<A: getargs::Argument> From<getargs::Error<A>> for Error<'_> {
    fn from(value: getargs::Error<A>) -> Self {
        match value {
            getargs::Error::RequiresValue(_) => Error::RequiresValue,
            getargs::Error::DoesNotRequireValue(_) => Error::DoesNotRequireValue,
            _ => Error::InvalidOption,
        }
    }
}

impl<'a> From<getargs_derive::Error<'a>> for Error<'a> {
    fn from(value: getargs_derive::Error<'a>) -> Self {
        Error::ArgumentParsing(value)
    }
}

impl Error<'_> {
    pub fn get_discriminant(&self) -> NonZeroU16 {
        unsafe { *<*const _>::from(self).cast::<NonZeroU16>() }
    }

    pub(crate) fn command_status(&self) -> usize {
        match self {
            Error::CommandNotFound => 127,
            Error::PermissionDenied
            | Error::NotExecutable
            | Error::CommandFailedToStart(_)
            | Error::SudoFailedToExecute(_) => 126,
            _ => 1,
        }
    }
}

impl From<fmt::Error> for Error<'_> {
    fn from(_: fmt::Error) -> Self {
        Error::Format
    }
}

impl Display for Error<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::ExitStatus(status) => write!(f, "{status}"),
            Error::Syntax(error) => t!(
                "errors.syntax_error_at_byte",
                arg0 = error.position,
                arg1 = error.message
            )
            .fmt(f),
            Error::FailedToWriteFile(error) => {
                t!("errors.failed_to_write_file", arg0 = error).fmt(f)
            }
            Error::LineTooLong => f.write_str(t!("errors.line_too_long")),
            Error::InvalidUtf8Input => f.write_str(t!("errors.invalid_utf_8_input")),
            Error::FailedToRename(error) => t!("errors.failed_to_rename_path", arg0 = error).fmt(f),
            Error::FailedToCreateSymbolicLink(error) => {
                t!("errors.failed_to_create_symbolic_link", arg0 = error).fmt(f)
            }
            Error::FailedToReadSymbolicLink(error) => {
                t!("errors.failed_to_read_symbolic_link", arg0 = error).fmt(f)
            }
            Error::Lifecycle(error) => t!("errors.lifecycle_request_failed", arg0 = error).fmt(f),
            Error::FailedToHidePassword(error) => {
                t!("errors.failed_to_hide_password", arg0 = error).fmt(f)
            }
            Error::FailedToRestoreTerminalEcho(error) => {
                t!("errors.failed_to_restore_terminal_echo", arg0 = error).fmt(f)
            }
            // The login loop handles it.
            #[cfg(feature = "console-management")]
            Error::ConsoleManagement(_) => Ok(()),
            Error::AuthenticationWait => f.write_str(t!("errors.authentication_wait")),
            Error::AuthenticationFailed(authentication::Error::InvalidPassword) => {
                f.write_str(t!("errors.wrong_name_or_password"))
            }
            Error::AuthenticationFailed(error) => {
                t!("errors.authentication_failed", arg0 = error).fmt(f)
            }
            Error::FailedToSetTaskUser(error) => {
                t!("errors.failed_to_set_task_user", arg0 = error).fmt(f)
            }
            Error::FailedToSetEnvironmentVariable(error) => {
                t!("errors.failed_to_set_environment_variable", arg0 = error).fmt(f)
            }
            Error::FailedToTokenizeCommandLine => {
                f.write_str(t!("errors.failed_to_tokenize_command_line"))
            }
            Error::MissingFileNameAfterRedirectOut => {
                f.write_str(t!("errors.missing_file_name_after_redirect_out"))
            }
            Error::MissingFileNameAfterRedirectIn => {
                f.write_str(t!("errors.missing_file_name_after_redirect_in"))
            }
            Error::MissingCommand => f.write_str(t!("execution.errors.missing_command")),
            Error::CommandNotFound => f.write_str(t!("execution.errors.command_not_found")),
            Error::FailedToGetTaskUser(error) => {
                t!("errors.failed_to_get_task_user", arg0 = error).fmt(f)
            }
            Error::FailedToGetTaskIdentifier => {
                f.write_str(t!("errors.failed_to_get_task_identifier"))
            }
            Error::InvalidPath => f.write_str(t!("errors.invalid_path")),
            Error::FailedToGetPath => f.write_str(t!("errors.failed_to_get_environment_variable")),
            Error::FailedToExecuteCommand => f.write_str(t!("errors.failed_to_execute_command")),
            #[cfg(feature = "process-control")]
            Error::FailedToStopTask(error) => Display::fmt(error, f),
            Error::FailedToJoinTask => f.write_str(t!("errors.failed_to_join_task")),
            Error::InvalidNumberOfArguments => {
                f.write_str(t!("errors.invalid_number_of_arguments"))
            }
            Error::FailedToRemoveEnvironmentVariable(error) => {
                t!("errors.failed_to_remove_environment_variable", arg0 = error).fmt(f)
            }
            Error::FailedToJoinPath => f.write_str(t!("errors.failed_to_join_path")),
            Error::FailedToCreateDirectory(error) => {
                t!("errors.failed_to_create_directory", arg0 = error).fmt(f)
            }
            Error::FailedToRemoveDirectory(error) => {
                t!("errors.failed_to_remove_directory", arg0 = error).fmt(f)
            }
            Error::FailedToOpenDirectory(error) => {
                t!("errors.failed_to_open_directory", arg0 = error).fmt(f)
            }
            Error::FailedToOpenFile(error) => t!("errors.failed_to_open_file", arg0 = error).fmt(f),
            Error::FailedToReadFile(error) => t!("errors.failed_to_read_file", arg0 = error).fmt(f),
            Error::RequiresValue => f.write_str(t!("errors.option_requires_a_value")),
            Error::DoesNotRequireValue => f.write_str(t!("errors.option_does_not_require_a_value")),
            #[cfg(feature = "crash-command")]
            Error::CrashReports(error) => t!("errors.crash_reports", arg0 = error).fmt(f),
            Error::InvalidArgument => f.write_str(t!("errors.invalid_argument")),
            Error::MissingPositionalArgument(name) => {
                t!("errors.missing_positional_argument", arg0 = name).fmt(f)
            }
            Error::InvalidOption => f.write_str(t!("errors.invalid_option")),
            Error::FailedToGetMetadata(error) => {
                t!("errors.failed_to_get_metadata", arg0 = error).fmt(f)
            }
            Error::FailedToSetCurrentDirectory(error) => {
                t!("errors.failed_to_set_current_directory", arg0 = error).fmt(f)
            }
            Error::FailedToReadDirectoryEntry(error) => {
                t!("errors.failed_to_read_directory_entry", arg0 = error).fmt(f)
            }
            #[cfg(feature = "network")]
            Error::NetworkUnavailable => f.write_str(t!("errors.network_unavailable")),
            #[cfg(feature = "network")]
            Error::FailedToResolve(error) => {
                t!("errors.failed_to_resolve_domain", arg0 = error).fmt(f)
            }
            #[cfg(feature = "network")]
            Error::FailedToCreateSocket(error) => {
                t!("errors.failed_to_create_socket", arg0 = error).fmt(f)
            }
            Error::ArgumentParsing(error) => {
                t!("errors.argument_parsing_error", arg0 = error).fmt(f)
            }
            Error::InvalidSleepDuration => f.write_str(t!("sleep.errors.invalid_duration")),
            Error::InvalidTimeZoneSetting => f.write_str(t!("time_zone.errors.invalid")),
            #[cfg(feature = "time-zone-command")]
            Error::TimeZoneRequiresRoot => f.write_str(t!("time_zone.errors.root_required")),
            #[cfg(feature = "time-zone-command")]
            Error::TimeZoneTargetNotRoot => f.write_str(t!("time_zone.errors.target_not_root")),
            #[cfg(any(feature = "time-zone-command", feature = "account-commands"))]
            Error::InvalidArguments(message) => write!(f, "{message}"),
            Error::FailedToSetTimeZone(error) => {
                t!("time_zone.errors.failed_to_set", arg0 = error).fmt(f)
            }
            Error::FailedToSetPermissions(error) => {
                t!("errors.failed_to_set_permissions", arg0 = error).fmt(f)
            }
            Error::Format => f.write_str(t!("errors.format_failed")),
            Error::SudoUsage => f.write_str(t!("sudo.errors.usage")),
            Error::SudoNotAllowed => f.write_str(t!("sudo.errors.not_allowed")),
            Error::SudoUnknownUser(user) => {
                t!("sudo.errors.unknown_user", arg0 = user.as_str()).fmt(f)
            }
            Error::SudoBuiltIn(command) => {
                t!("sudo.errors.built_in", arg0 = command.as_str()).fmt(f)
            }
            Error::SudoLockedOut(seconds) => t!("sudo.errors.locked_out", arg0 = seconds).fmt(f),
            Error::SudoAborted => f.write_str(t!("sudo.errors.aborted")),
            Error::SudoFailedToExecute(error) => {
                t!("sudo.errors.failed_to_execute", arg0 = error).fmt(f)
            }
            Error::SudoCommandNotAllowed(command) => {
                t!("sudo.errors.command_not_allowed", arg0 = command.as_str()).fmt(f)
            }
            Error::SudoBusy => f.write_str(t!("sudo.errors.busy")),
            Error::SudoEchoNotSuppressed(error) => {
                t!("sudo.errors.echo_not_suppressed", arg0 = error).fmt(f)
            }
            Error::SudoPasswordTooLong => f.write_str(t!("sudo.errors.password_too_long")),
            #[cfg(feature = "time-commands")]
            Error::InvalidDateTime => f.write_str(t!("errors.invalid_date_time")),
            #[cfg(feature = "time-commands")]
            Error::BeforeBuildDate => f.write_str(t!("errors.before_build_date")),
            #[cfg(any(
                feature = "time-commands",
                feature = "factory-reset",
                feature = "static-address"
            ))]
            Error::NotRoot => f.write_str(t!("errors.not_root")),
            #[cfg(feature = "factory-reset")]
            Error::FactoryReset(error) => {
                write!(f, "{} {error}", t!("factory_reset.failed"))
            }
            #[cfg(feature = "factory-reset")]
            Error::FactoryResetUsage => f.write_str(t!("factory_reset.usage")),
            #[cfg(feature = "factory-reset")]
            Error::FactoryResetTerminalRequired => {
                f.write_str(t!("factory_reset.terminal_required"))
            }
            #[cfg(feature = "factory-reset")]
            Error::FactoryResetRestartUnavailable => {
                f.write_str(t!("factory_reset.restart_unavailable"))
            }
            #[cfg(feature = "factory-reset")]
            Error::FactoryResetRestartFailed(error) => {
                write!(f, "{} {error}", t!("factory_reset.restart_manually"))
            }
            #[cfg(feature = "time-commands")]
            Error::InvalidTimeZone(error) => write!(f, "{error}"),
            #[cfg(feature = "time-commands")]
            Error::RealTimeClockNotValid => f.write_str(t!("errors.real_time_clock_not_valid")),
            #[cfg(any(feature = "time-commands", feature = "gpio-command"))]
            Error::InvalidSubcommand(command) => {
                t!("errors.invalid_subcommand", arg0 = command).fmt(f)
            }
            #[cfg(any(
                feature = "time-commands",
                feature = "log-command",
                feature = "gpio-command",
                feature = "static-address"
            ))]
            Error::FailedToControlDevice(error) => {
                t!("errors.failed_to_control_device", arg0 = error).fmt(f)
            }
            #[cfg(feature = "time-commands")]
            Error::Time(error) => write!(f, "{error}"),
            #[cfg(feature = "time-commands")]
            Error::ManualTime(error) => write!(f, "{error}"),
            Error::FailedToReadEnvironmentVariable(error) => {
                t!("errors.failed_to_read_environment_variable", arg0 = error).fmt(f)
            }
            Error::PasswordsDoNotMatch => f.write_str(t!("errors.passwords_do_not_match")),
            Error::PermissionDenied => f.write_str(t!("errors.permission_denied")),
            #[cfg(feature = "wifi-command")]
            Error::Wifi(error) => write!(f, "{error}"),
            #[cfg(feature = "static-address")]
            Error::StaticAddress(error) => write!(f, "{error}"),
            #[cfg(feature = "mqtt-command")]
            Error::Mqtt(error) => write!(f, "{error}"),
            #[cfg(feature = "account-commands")]
            Error::AccountChangeFailed(error) => write!(f, "{error}"),
            #[cfg(feature = "account-commands")]
            Error::AccountRootRequired(command) => {
                t!("errors.account_root_required", arg0 = command.as_str()).fmt(f)
            }
            #[cfg(feature = "account-commands")]
            Error::AccountNameRequired => f.write_str(t!("errors.account_name_required")),
            Error::NotExecutable => f.write_str(t!("errors.not_executable")),
            Error::CommandFailedToStart(error) => {
                write!(f, "{}: {error}", t!("errors.failed_to_execute_command"))
            }
        }
    }
}

impl From<Error<'_>> for NonZeroUsize {
    fn from(error: Error<'_>) -> Self {
        match error {
            Error::ExitStatus(status) => status,
            error => error.get_discriminant().into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;
    use alloc::string::String;

    #[test]
    fn parser_error_keeps_the_borrowed_argument() {
        let input = String::from("not-a-number");
        let error: Error<'_> = getargs_derive::Error::InvalidValue {
            name: "--lines <LINES>",
            value: input.as_str(),
        }
        .into();
        let Error::ArgumentParsing(getargs_derive::Error::InvalidValue { value, .. }) = error
        else {
            panic!("parser error was not preserved");
        };
        assert_eq!(value.as_ptr(), input.as_ptr());
    }
}
