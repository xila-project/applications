mod authentication;
#[cfg(all(test, feature = "console-management"))]
pub(crate) use authentication::console_management;
mod change_directory;
mod chmod;
#[cfg(feature = "time-commands")]
mod civil_time;
mod clear;
mod concatenate;
mod cp;
#[cfg(feature = "crash-command")]
mod crash;
#[cfg(feature = "time-commands")]
mod date;
mod directory;
#[cfg(feature = "network")]
mod dns;
mod echo;
mod environment_variables;
pub(crate) mod execute;
mod exit;
#[cfg(feature = "file-utilities")]
mod find;
#[cfg(feature = "gpio-command")]
mod gpio;
#[cfg(feature = "file-utilities")]
mod grep;
#[cfg(feature = "file-utilities")]
mod head;
mod help;
mod interrupt;
#[cfg(feature = "network")]
pub(crate) mod ip;
mod list;
mod ln;
#[cfg(feature = "log-command")]
mod log;
#[cfg(feature = "mqtt-command")]
pub(crate) mod mqtt;
mod mv;
#[cfg(feature = "network")]
mod ping;
mod power;
mod print_working_directory;
#[cfg(feature = "process-control")]
mod processes;
#[cfg(feature = "time-commands")]
mod real_time_clock;
mod realpath;
#[cfg(feature = "factory-reset")]
mod reset;
mod sleep;
mod statistics;
#[cfg(feature = "file-utilities")]
mod tail;
#[cfg(feature = "time-zone-command")]
pub(crate) mod time_zone;
mod touch;
#[cfg(feature = "file-utilities")]
mod tree;
#[cfg(feature = "time-commands")]
mod uptime;
#[cfg(feature = "network")]
mod web_request;
mod which;
#[cfg(feature = "wifi-command")]
pub(crate) mod wifi;
#[cfg(feature = "file-utilities")]
mod word_count;

use crate::Result;
#[cfg(feature = "account-commands")]
use crate::accounts;
use alloc::{borrow::ToOwned, boxed::Box};
use core::{
    fmt,
    future::{Future, ready},
    pin::Pin,
};
use xila::file_system::Path;
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::PathOwned,
    task::TaskIdentifier,
};

#[cfg(feature = "wifi-command")]
use self::wifi::WifiCommand;
use self::{
    change_directory::ChangeDirectoryCommand,
    chmod::ChmodCommand,
    clear::ClearCommand,
    concatenate::ConcatenateCommand,
    cp::CopyCommand,
    directory::{CreateDirectoryCommand, RemoveDirectoryCommand, RemoveFileCommand},
    echo::EchoCommand,
    environment_variables::{
        PrintEnvironmentVariableCommand, RemoveEnvironmentVariableCommand,
        SetEnvironmentVariableCommand,
    },
    exit::ExitCommand,
    list::ListCommand,
    mv::MoveCommand,
    print_working_directory::PrintWorkingDirectoryCommand,
    sleep::SleepCommand,
    statistics::StatisticsCommand,
    touch::TouchCommand,
    which::WhichCommand,
};
#[cfg(feature = "time-commands")]
use self::{date::DateCommand, real_time_clock::RealTimeClockCommand, uptime::UptimeCommand};
#[cfg(feature = "network")]
use self::{
    dns::DnsResolveCommand, ip::IpCommand, ping::PingCommand, web_request::WebRequestCommand,
};
#[cfg(feature = "file-utilities")]
use self::{
    find::FindCommand, grep::GrepCommand, head::HeadCommand, tail::TailCommand, tree::TreeCommand,
    word_count::WordCountCommand,
};

pub(crate) use interrupt::STOPPED_STATUS;
pub use interrupt::StopRequest;

pub trait CommandContext {
    fn executable_context(&self) -> &'static ExecutableContext;
    fn task_id(&self) -> TaskIdentifier;
    fn stop_request(&self) -> StopRequest {
        StopRequest::new(self.executable_context().task_manager, self.task_id())
    }
    fn current_directory(&self) -> &Path;
    fn set_current_directory(&mut self, directory: PathOwned);
    fn stop(&mut self);
    async fn write_out_fmt(&mut self, arguments: fmt::Arguments<'_>) -> Result<()>;
    async fn write_out(&mut self, buffer: &[u8]) -> Result<()>;
    async fn write_out_line(&mut self, buffer: &[u8]) -> Result<()>;
    fn standard(&mut self) -> &mut Standard<'static>;
    fn current_directory_owned(&self) -> PathOwned {
        self.current_directory().to_owned()
    }
}

pub trait UserCommand {
    async fn execute<'a, I, C>(
        &self,
        context: &mut C,
        options: &mut getargs::Options<&'a str, I>,
        paths: &str,
    ) -> Result<(), crate::Error<'a>>
    where
        I: Iterator<Item = &'a str>,
        C: CommandContext;
}

#[derive(Clone, Copy)]
pub enum UserCommandKind {
    True,
    False,
    Exit,
    Poweroff,
    Reboot,
    #[cfg(feature = "factory-reset")]
    Reset,
    ChangeDirectory,
    Echo,
    List,
    Clear,
    Chmod,
    Concatenate,
    #[cfg(feature = "crash-command")]
    Crash,
    #[cfg(feature = "gpio-command")]
    Gpio,
    #[cfg(feature = "file-utilities")]
    Grep,
    Statistics,
    #[cfg(feature = "process-control")]
    Processes,
    #[cfg(feature = "process-control")]
    Stop,
    CreateDirectory,
    SetEnvironmentVariable,
    RemoveEnvironmentVariable,
    RemoveFile,
    RemoveDirectory,
    #[cfg(feature = "network")]
    WebRequest,
    #[cfg(feature = "network")]
    DnsResolve,
    #[cfg(feature = "network")]
    Ping,
    #[cfg(feature = "network")]
    Ip,
    PrintWorkingDirectory,
    Realpath,
    PrintEnvironmentVariable,
    Which,
    #[cfg(feature = "file-utilities")]
    WordCount,
    #[cfg(feature = "file-utilities")]
    Head,
    #[cfg(feature = "file-utilities")]
    Tail,
    #[cfg(feature = "time-zone-command")]
    TimeZone,
    #[cfg(feature = "wifi-command")]
    Wifi,
    #[cfg(feature = "mqtt-command")]
    Mqtt,
    Touch,
    Sleep,
    Help,
    #[cfg(feature = "file-utilities")]
    Tree,
    Move,
    Copy,
    Link,
    ReadLink,
    #[cfg(feature = "file-utilities")]
    Find,
    #[cfg(feature = "log-command")]
    Log,
    #[cfg(feature = "time-commands")]
    Date,
    #[cfg(feature = "time-commands")]
    Uptime,
    #[cfg(feature = "time-commands")]
    RealTimeClock,
    /// Handled by `Shell::run_arguments` before built-ins; listed for `help`.
    Sudo,
    /// Handled by `Shell::run_arguments`, as `Sudo`.
    #[cfg(feature = "account-commands")]
    Account(accounts::Command),
}

/// Names and help text shared by command resolution and `help`.
/// Register new built-ins here so they are discoverable in the shell.
pub(super) const BUILTINS: &[(&str, UserCommandKind, &str)] = &[
    (
        "true",
        UserCommandKind::True,
        "Usage: true\nReturn success without output.",
    ),
    (
        "false",
        UserCommandKind::False,
        "Usage: false\nReturn status 1 without output.",
    ),
    ("exit", UserCommandKind::Exit, exit::ExitArguments::HELP),
    (
        "poweroff",
        UserCommandKind::Poweroff,
        power::PoweroffArguments::HELP,
    ),
    (
        "reboot",
        UserCommandKind::Reboot,
        power::RebootArguments::HELP,
    ),
    #[cfg(feature = "factory-reset")]
    ("reset", UserCommandKind::Reset, reset::ResetArguments::HELP),
    (
        "cd",
        UserCommandKind::ChangeDirectory,
        change_directory::ChangeDirectoryArguments::HELP,
    ),
    (
        "echo",
        UserCommandKind::Echo,
        "Usage: echo [TEXT]...\nPrint text and expand environment variables.",
    ),
    ("ls", UserCommandKind::List, list::ListArguments::HELP),
    (
        "ln",
        UserCommandKind::Link,
        "Usage: ln TARGET LINK\nCreate a symbolic link.",
    ),
    (
        "readlink",
        UserCommandKind::ReadLink,
        "Usage: readlink LINK\nPrint a symbolic link target.",
    ),
    ("clear", UserCommandKind::Clear, clear::ClearArguments::HELP),
    #[cfg(feature = "crash-command")]
    ("crash", UserCommandKind::Crash, crash::CrashArguments::HELP),
    (
        "cat",
        UserCommandKind::Concatenate,
        "Usage: cat [FILE]...\nPrint file contents.",
    ),
    #[cfg(feature = "gpio-command")]
    ("gpio", UserCommandKind::Gpio, gpio::GpioArguments::HELP),
    #[cfg(feature = "file-utilities")]
    (
        "grep",
        UserCommandKind::Grep,
        "Usage: grep PATTERN [FILE]...\nPrint lines containing the literal pattern; read standard input when no file is given or FILE is -.",
    ),
    (
        "stat",
        UserCommandKind::Statistics,
        statistics::StatisticsArguments::HELP,
    ),
    #[cfg(feature = "process-control")]
    (
        "processes",
        UserCommandKind::Processes,
        processes::ListArguments::HELP,
    ),
    #[cfg(feature = "process-control")]
    (
        "stop",
        UserCommandKind::Stop,
        processes::StopArguments::HELP,
    ),
    (
        "mkdir",
        UserCommandKind::CreateDirectory,
        directory::DirectoryCreateArguments::HELP,
    ),
    (
        "export",
        UserCommandKind::SetEnvironmentVariable,
        environment_variables::SetEnvironmentVariableArguments::HELP,
    ),
    (
        "unset",
        UserCommandKind::RemoveEnvironmentVariable,
        environment_variables::RemoveEnvironmentVariableArguments::HELP,
    ),
    (
        "rm",
        UserCommandKind::RemoveFile,
        directory::FileRemoveArguments::HELP,
    ),
    (
        "rmdir",
        UserCommandKind::RemoveDirectory,
        directory::DirectoryRemoveArguments::HELP,
    ),
    #[cfg(feature = "network")]
    (
        "web_request",
        UserCommandKind::WebRequest,
        "Usage: web_request [-h HEADER] [-m METHOD] [-b BODY] [-f BODY_FILE] URL\nSend an HTTP request.",
    ),
    #[cfg(feature = "network")]
    (
        "dns_resolve",
        UserCommandKind::DnsResolve,
        dns::DnsResolveArguments::HELP,
    ),
    #[cfg(feature = "network")]
    ("ping", UserCommandKind::Ping, ping::PingArguments::HELP),
    #[cfg(feature = "network")]
    ("ip", UserCommandKind::Ip, ip::IpArguments::HELP),
    (
        "pwd",
        UserCommandKind::PrintWorkingDirectory,
        "Usage: pwd\nPrint the current directory.",
    ),
    (
        "realpath",
        UserCommandKind::Realpath,
        realpath::RealpathArguments::HELP,
    ),
    (
        "printenv",
        UserCommandKind::PrintEnvironmentVariable,
        environment_variables::GetEnvironmentVariableArguments::HELP,
    ),
    ("which", UserCommandKind::Which, which::WhichArguments::HELP),
    #[cfg(feature = "file-utilities")]
    (
        "wc",
        UserCommandKind::WordCount,
        word_count::WordCountArguments::HELP,
    ),
    #[cfg(feature = "file-utilities")]
    ("head", UserCommandKind::Head, head::HeadArguments::HELP),
    #[cfg(feature = "file-utilities")]
    ("tail", UserCommandKind::Tail, tail::TailArguments::HELP),
    #[cfg(feature = "time-zone-command")]
    (
        "time_zone",
        UserCommandKind::TimeZone,
        time_zone::TimeZoneArguments::HELP,
    ),
    #[cfg(feature = "wifi-command")]
    ("wifi", UserCommandKind::Wifi, wifi::WifiArguments::HELP),
    #[cfg(feature = "mqtt-command")]
    ("mqtt", UserCommandKind::Mqtt, mqtt::MqttArguments::HELP),
    ("help", UserCommandKind::Help, help::HelpArguments::HELP),
    #[cfg(feature = "file-utilities")]
    ("tree", UserCommandKind::Tree, tree::TreeArguments::HELP),
    #[cfg(feature = "file-utilities")]
    ("find", UserCommandKind::Find, find::FindArguments::HELP),
    ("mv", UserCommandKind::Move, mv::MoveArguments::HELP),
    ("cp", UserCommandKind::Copy, cp::CopyArguments::HELP),
    ("sleep", UserCommandKind::Sleep, sleep::SleepArguments::HELP),
    ("chmod", UserCommandKind::Chmod, chmod::ChmodArguments::HELP),
    #[cfg(feature = "log-command")]
    ("log", UserCommandKind::Log, log::LogArguments::HELP),
    (
        "touch",
        UserCommandKind::Touch,
        "Usage: touch FILE...\nCreate missing files and update access and modification times.",
    ),
    #[cfg(feature = "time-commands")]
    ("date", UserCommandKind::Date, date::DateArguments::HELP),
    #[cfg(feature = "time-commands")]
    (
        "real_time_clock",
        UserCommandKind::RealTimeClock,
        real_time_clock::RealTimeClockArguments::HELP,
    ),
    #[cfg(feature = "time-commands")]
    (
        "uptime",
        UserCommandKind::Uptime,
        uptime::UptimeArguments::HELP,
    ),
    #[cfg(feature = "account-commands")]
    (
        "passwd",
        UserCommandKind::Account(accounts::Command::Password),
        accounts::PASSWORD.help,
    ),
    #[cfg(feature = "account-commands")]
    (
        "id",
        UserCommandKind::Account(accounts::Command::Identity),
        accounts::IDENTITY.help,
    ),
    #[cfg(feature = "account-commands")]
    (
        "groups",
        UserCommandKind::Account(accounts::Command::Groups),
        accounts::GROUPS.help,
    ),
    (
        "sudo",
        UserCommandKind::Sudo,
        "Usage: sudo [-u USER] COMMAND [ARGUMENT]...\nRun a command as root, or as USER, after entering your password. Only members of the sudo group may use it, from a terminal that can hide the password. External commands must be in /applications/executables. Commands run with a fixed, minimal environment. The time_zone and account built-ins are supported when enabled. WebAssembly guests do not run under sudo.",
    ),
];

pub fn resolve_user_command(name: &str) -> Option<UserCommandKind> {
    BUILTINS
        .iter()
        .find(|entry| entry.0 == name)
        .map(|entry| entry.1)
}

/// Create the future of one built-in command in a heap block of its own size.
///
/// One future for all commands would reserve the space of the largest one in
/// each command line. This function is not async and not inlined, so that no
/// poll function keeps stack space for the command futures.
#[inline(never)]
fn start_user_command<'b, 'a: 'b, I, C>(
    kind: UserCommandKind,
    context: &'b mut C,
    options: &'b mut getargs::Options<&'a str, I>,
    paths: &'b str,
) -> Pin<Box<dyn Future<Output = Result<(), crate::Error<'a>>> + 'b>>
where
    I: Iterator<Item = &'a str>,
    C: CommandContext,
{
    match kind {
        UserCommandKind::True => Box::pin(ready(Ok(()))),
        UserCommandKind::False => Box::pin(ready(Err(crate::Error::ExitStatus(
            core::num::NonZeroUsize::MIN,
        )))),
        UserCommandKind::Poweroff => Box::pin(power::execute(
            context,
            options,
            xila::lifecycle::Action::PowerOff,
        )),
        UserCommandKind::Reboot => Box::pin(power::execute(
            context,
            options,
            xila::lifecycle::Action::Restart,
        )),
        #[cfg(feature = "factory-reset")]
        UserCommandKind::Reset => Box::pin(reset::execute(context, options)),
        UserCommandKind::Exit => Box::pin(ExitCommand.execute(context, options, paths)),
        UserCommandKind::ChangeDirectory => {
            Box::pin(ChangeDirectoryCommand.execute(context, options, paths))
        }
        UserCommandKind::Echo => Box::pin(EchoCommand.execute(context, options, paths)),
        UserCommandKind::List => Box::pin(ListCommand.execute(context, options, paths)),
        UserCommandKind::Clear => Box::pin(ClearCommand.execute(context, options, paths)),
        #[cfg(feature = "crash-command")]
        UserCommandKind::Crash => Box::pin(crash::CrashCommand.execute(context, options, paths)),
        UserCommandKind::Chmod => Box::pin(ChmodCommand.execute(context, options, paths)),
        UserCommandKind::Concatenate => {
            Box::pin(ConcatenateCommand.execute(context, options, paths))
        }
        #[cfg(feature = "gpio-command")]
        UserCommandKind::Gpio => Box::pin(gpio::GpioCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::Grep => Box::pin(GrepCommand.execute(context, options, paths)),
        UserCommandKind::Statistics => Box::pin(StatisticsCommand.execute(context, options, paths)),
        #[cfg(feature = "process-control")]
        UserCommandKind::Processes => Box::pin(processes::list(context, options)),
        #[cfg(feature = "process-control")]
        UserCommandKind::Stop => Box::pin(processes::stop(context, options)),
        UserCommandKind::CreateDirectory => {
            Box::pin(CreateDirectoryCommand.execute(context, options, paths))
        }
        UserCommandKind::SetEnvironmentVariable => {
            Box::pin(SetEnvironmentVariableCommand.execute(context, options, paths))
        }
        UserCommandKind::RemoveEnvironmentVariable => {
            Box::pin(RemoveEnvironmentVariableCommand.execute(context, options, paths))
        }
        UserCommandKind::RemoveFile => Box::pin(RemoveFileCommand.execute(context, options, paths)),
        UserCommandKind::RemoveDirectory => {
            Box::pin(RemoveDirectoryCommand.execute(context, options, paths))
        }
        #[cfg(feature = "network")]
        UserCommandKind::WebRequest => Box::pin(WebRequestCommand.execute(context, options, paths)),
        #[cfg(feature = "network")]
        UserCommandKind::DnsResolve => Box::pin(DnsResolveCommand.execute(context, options, paths)),
        #[cfg(feature = "network")]
        UserCommandKind::Ping => Box::pin(PingCommand.execute(context, options, paths)),
        #[cfg(feature = "network")]
        UserCommandKind::Ip => Box::pin(IpCommand.execute(context, options, paths)),
        UserCommandKind::PrintWorkingDirectory => {
            Box::pin(PrintWorkingDirectoryCommand.execute(context, options, paths))
        }
        UserCommandKind::Realpath => {
            Box::pin(realpath::RealpathCommand.execute(context, options, paths))
        }
        UserCommandKind::PrintEnvironmentVariable => {
            Box::pin(PrintEnvironmentVariableCommand.execute(context, options, paths))
        }
        UserCommandKind::Which => Box::pin(WhichCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::WordCount => Box::pin(WordCountCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::Head => Box::pin(HeadCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::Tail => Box::pin(TailCommand.execute(context, options, paths)),
        #[cfg(feature = "time-zone-command")]
        UserCommandKind::TimeZone => {
            Box::pin(time_zone::TimeZoneCommand.execute(context, options, paths))
        }
        #[cfg(feature = "wifi-command")]
        UserCommandKind::Wifi => Box::pin(WifiCommand.execute(context, options, paths)),
        #[cfg(feature = "mqtt-command")]
        UserCommandKind::Mqtt => Box::pin(mqtt::MqttCommand.execute(context, options, paths)),
        UserCommandKind::Touch => Box::pin(TouchCommand.execute(context, options, paths)),
        UserCommandKind::Sleep => Box::pin(SleepCommand.execute(context, options, paths)),
        UserCommandKind::Help => Box::pin(help::HelpCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::Tree => Box::pin(TreeCommand.execute(context, options, paths)),
        #[cfg(feature = "file-utilities")]
        UserCommandKind::Find => Box::pin(FindCommand.execute(context, options, paths)),
        UserCommandKind::Move => Box::pin(MoveCommand.execute(context, options, paths)),
        UserCommandKind::Copy => Box::pin(CopyCommand.execute(context, options, paths)),
        UserCommandKind::Link => Box::pin(ln::LinkCommand.execute(context, options, paths)),
        UserCommandKind::ReadLink => Box::pin(ln::ReadLinkCommand.execute(context, options, paths)),
        #[cfg(feature = "log-command")]
        UserCommandKind::Log => Box::pin(log::LogCommand.execute(context, options, paths)),
        #[cfg(feature = "time-commands")]
        UserCommandKind::Date => Box::pin(DateCommand.execute(context, options, paths)),
        #[cfg(feature = "time-commands")]
        UserCommandKind::Uptime => Box::pin(UptimeCommand.execute(context, options, paths)),
        #[cfg(feature = "time-commands")]
        UserCommandKind::RealTimeClock => {
            Box::pin(RealTimeClockCommand.execute(context, options, paths))
        }
        // `sudo` reads a password from the Shell's own input, so the Shell runs
        // it before resolving built-ins and it never reaches this dispatch.
        UserCommandKind::Sudo => Box::pin(ready(Err(crate::Error::SudoUsage))),
        #[cfg(feature = "account-commands")]
        UserCommandKind::Account(_) => Box::pin(ready(Err(crate::Error::CommandNotFound))),
    }
}

/// Whether a command must see a stop request itself, because it must not be
/// dropped at each await point.
fn handles_stop_request(kind: UserCommandKind) -> bool {
    match kind {
        // Turns the terminal echo on again after the password input.
        #[cfg(feature = "wifi-command")]
        UserCommandKind::Wifi => true,
        // Erases the password from the memory.
        #[cfg(feature = "mqtt-command")]
        UserCommandKind::Mqtt => true,
        // An erase that started runs to its end and restarts the device.
        #[cfg(feature = "factory-reset")]
        UserCommandKind::Reset => true,
        _ => false,
    }
}

/// Run one built-in command until it ends or until its task must stop.
///
/// A stop request drops the command. The drop closes its files, directories,
/// sockets and device nodes, and a closed device node cancels its request. The
/// file system keeps what the command wrote before, for example the first part
/// of a copy.
pub async fn dispatch_user_command<'a, I, C>(
    kind: UserCommandKind,
    context: &mut C,
    options: &mut getargs::Options<&'a str, I>,
    paths: &str,
) -> Result<(), crate::Error<'a>>
where
    I: Iterator<Item = &'a str>,
    C: CommandContext,
{
    let stop = if handles_stop_request(kind) {
        StopRequest::default()
    } else {
        context.stop_request()
    };
    let result = {
        let mut command = start_user_command(kind, context, options, paths);
        stop.unless(command.as_mut()).await
    }
    .unwrap_or(Err(crate::Error::ExitStatus(STOPPED_STATUS)));

    match result {
        Err(crate::Error::ArgumentParsing(error)) if error.is_help() || error.is_version() => {
            context.write_out_fmt(format_args!("{error}\n")).await?;
            Ok(())
        }
        #[cfg(feature = "wifi-command")]
        Err(crate::Error::ArgumentParsing(_)) if matches!(kind, UserCommandKind::Wifi) => {
            Err(crate::Error::Wifi(wifi::WifiError::Usage))
        }
        result => result,
    }
}

fn check_no_more_options<'a, I>(options: &mut getargs::Options<&'a str, I>) -> crate::Result<()>
where
    I: Iterator<Item = &'a str>,
{
    if Ok(None) != options.next_opt() {
        return Err(crate::Error::InvalidOption);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{UserCommandKind, resolve_user_command};
    use xila::task;

    const FILE_UTILITIES: [&str; 6] = ["find", "grep", "head", "tail", "tree", "wc"];

    #[derive(Default)]
    pub(super) struct HelpContext {
        pub(super) output: alloc::string::String,
        pub(super) executable_context: Option<&'static xila::executable::ExecutableContext>,
        pub(super) task: Option<xila::task::TaskIdentifier>,
    }

    impl super::CommandContext for HelpContext {
        fn stop_request(&self) -> super::StopRequest {
            Default::default()
        }
        fn executable_context(&self) -> &'static xila::executable::ExecutableContext {
            self.executable_context
                .expect("help must not access OS services")
        }
        fn task_id(&self) -> xila::task::TaskIdentifier {
            self.task.expect("help must not access the current task")
        }
        fn current_directory(&self) -> &xila::file_system::Path {
            self.task
                .expect("help must not access the current directory");
            xila::file_system::Path::ROOT
        }
        fn set_current_directory(&mut self, _: xila::file_system::PathOwned) {
            panic!("help must not change directory")
        }
        fn stop(&mut self) {
            panic!("exit --help must not stop the shell")
        }
        async fn write_out_fmt(
            &mut self,
            arguments: core::fmt::Arguments<'_>,
        ) -> crate::Result<()> {
            use core::fmt::Write;
            self.output.write_fmt(arguments).map_err(Into::into)
        }
        async fn write_out(&mut self, _: &[u8]) -> crate::Result<()> {
            panic!("unexpected byte output")
        }
        async fn write_out_line(&mut self, _: &[u8]) -> crate::Result<()> {
            panic!("unexpected line output")
        }
        fn standard(&mut self) -> &mut xila::executable::Standard<'static> {
            panic!("help must not write to stderr")
        }
    }

    #[test]
    fn builtin_help_is_successful_output_without_side_effects() {
        use core::{
            future::Future,
            task::{Context, Poll, Waker},
        };

        for (name, kind) in [
            #[cfg(feature = "file-utilities")]
            ("head", UserCommandKind::Head),
            (
                "sleep",
                resolve_user_command("sleep").expect("sleep builtin"),
            ),
            #[cfg(feature = "file-utilities")]
            ("tree", UserCommandKind::Tree),
            #[cfg(feature = "file-utilities")]
            ("find", UserCommandKind::Find),
            ("mv", UserCommandKind::Move),
            ("exit", UserCommandKind::Exit),
            #[cfg(feature = "network")]
            ("ping", UserCommandKind::Ping),
            ("ls", UserCommandKind::List),
            #[cfg(feature = "file-utilities")]
            ("tail", UserCommandKind::Tail),
            #[cfg(feature = "file-utilities")]
            ("wc", UserCommandKind::WordCount),
            ("cd", UserCommandKind::ChangeDirectory),
            ("clear", UserCommandKind::Clear),
            ("chmod", UserCommandKind::Chmod),
            ("realpath", UserCommandKind::Realpath),
            ("touch", UserCommandKind::Touch),
            ("mkdir", UserCommandKind::CreateDirectory),
            ("rm", UserCommandKind::RemoveFile),
            ("rmdir", UserCommandKind::RemoveDirectory),
            ("stat", UserCommandKind::Statistics),
            ("export", UserCommandKind::SetEnvironmentVariable),
            ("unset", UserCommandKind::RemoveEnvironmentVariable),
            ("printenv", UserCommandKind::PrintEnvironmentVariable),
            ("which", UserCommandKind::Which),
            #[cfg(feature = "network")]
            ("dns_resolve", UserCommandKind::DnsResolve),
            #[cfg(feature = "network")]
            ("ip", UserCommandKind::Ip),
            #[cfg(feature = "wifi-command")]
            ("wifi", UserCommandKind::Wifi),
            #[cfg(feature = "gpio-command")]
            ("gpio", UserCommandKind::Gpio),
            #[cfg(feature = "mqtt-command")]
            ("mqtt", UserCommandKind::Mqtt),
        ] {
            let mut context = HelpContext {
                output: alloc::string::String::new(),
                ..Default::default()
            };
            let mut options = getargs::Options::new(["--help"].into_iter());
            {
                let mut future = core::pin::pin!(super::dispatch_user_command(
                    kind,
                    &mut context,
                    &mut options,
                    ""
                ));
                let mut task_context = Context::from_waker(Waker::noop());
                assert!(matches!(
                    future.as_mut().poll(&mut task_context),
                    Poll::Ready(Ok(()))
                ));
            }
            assert!(context.output.contains(&alloc::format!("Usage: {name}")));
        }
    }

    #[cfg(all(
        feature = "network",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[task::test]
    async fn network_commands_report_a_missing_network_manager() {
        use alloc::string::ToString;

        let standard = testing::initialize(false, false).await;
        let mut context = HelpContext {
            executable_context: Some(standard.context),
            ..Default::default()
        };

        for name in ["dns_resolve", "ping"] {
            let mut options = getargs::Options::new(["example.org"].into_iter());
            let error = super::dispatch_user_command(
                resolve_user_command(name).unwrap(),
                &mut context,
                &mut options,
                "",
            )
            .await
            .unwrap_err();

            assert!(matches!(error, crate::Error::NetworkUnavailable));
            assert_eq!(
                error.to_string(),
                xila::internationalization::t!("errors.network_unavailable").to_string()
            );
        }
    }

    #[cfg(all(
        feature = "network",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[task::test]
    async fn dns_reports_no_available_network_interface() {
        let standard = testing::initialize(false, true).await;
        let mut context = HelpContext {
            executable_context: Some(standard.context),
            ..Default::default()
        };
        let mut options = getargs::Options::new(["-a", "example.org"].into_iter());

        super::dispatch_user_command(UserCommandKind::DnsResolve, &mut context, &mut options, "")
            .await
            .unwrap();

        assert_eq!(
            context.output,
            alloc::format!(
                "{}\n",
                xila::internationalization::t!(
                    "dns.errors.no_network_interface",
                    arg0 = "example.org"
                )
            )
        );
    }

    #[cfg(all(
        feature = "network",
        any(target_os = "linux", target_os = "macos", target_os = "windows")
    ))]
    #[task::test]
    async fn ping_reports_no_available_network_interface() {
        let standard = testing::initialize(false, true).await;
        let mut context = HelpContext {
            executable_context: Some(standard.context),
            ..Default::default()
        };
        let mut options = getargs::Options::new(["example.org"].into_iter());

        super::dispatch_user_command(UserCommandKind::Ping, &mut context, &mut options, "")
            .await
            .unwrap();

        assert_eq!(
            context.output,
            alloc::format!(
                "{}\n",
                xila::internationalization::t!(
                    "dns.errors.no_network_interface",
                    arg0 = "example.org"
                )
            )
        );
    }

    #[task::test]
    async fn sleep_yields_then_completes_without_accessing_os_services() {
        use core::{
            future::{Future, poll_fn},
            task::Poll,
        };
        let mut context = HelpContext {
            output: alloc::string::String::new(),
            ..Default::default()
        };
        let mut options = getargs::Options::new(["5ms"].into_iter());
        let mut future = core::pin::pin!(super::dispatch_user_command(
            resolve_user_command("sleep").unwrap(),
            &mut context,
            &mut options,
            ""
        ));
        let start = std::time::Instant::now();
        poll_fn(|task_context| {
            assert!(matches!(future.as_mut().poll(task_context), Poll::Pending));
            Poll::Ready(())
        })
        .await;
        future.await.unwrap();
        // Embassy truncates its clock to microseconds; allow for that rounding.
        assert!(start.elapsed() >= core::time::Duration::from_millis(4));
    }

    #[task::test]
    async fn sleep_zero_completes_without_output() {
        let mut context = HelpContext {
            output: alloc::string::String::new(),
            ..Default::default()
        };
        let mut options = getargs::Options::new(["0"].into_iter());
        super::dispatch_user_command(
            resolve_user_command("sleep").unwrap(),
            &mut context,
            &mut options,
            "",
        )
        .await
        .unwrap();
        assert!(context.output.is_empty());
    }

    #[test]
    fn sleep_rejects_invalid_duration_before_waiting() {
        use core::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let mut context = HelpContext {
            output: alloc::string::String::new(),
            ..Default::default()
        };
        let mut options = getargs::Options::new(["1.5s"].into_iter());
        let mut future = core::pin::pin!(super::dispatch_user_command(
            resolve_user_command("sleep").unwrap(),
            &mut context,
            &mut options,
            ""
        ));
        let mut task_context = Context::from_waker(Waker::noop());
        assert!(matches!(
            future.as_mut().poll(&mut task_context),
            Poll::Ready(Err(crate::Error::InvalidSleepDuration))
        ));
    }

    #[test]
    fn help_lists_builtins_and_shows_usage_without_running_commands() {
        use core::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        for (arguments, expected) in [
            (
                alloc::vec![],
                xila::internationalization::t!("help.built_in_commands_title"),
            ),
            (alloc::vec!["exit"], "Usage: exit"),
            (alloc::vec!["cat"], "Usage: cat"),
            (alloc::vec!["echo"], "Usage: echo"),
            (alloc::vec!["pwd"], "Usage: pwd"),
            #[cfg(feature = "network")]
            (alloc::vec!["web_request"], "Usage: web_request"),
            (alloc::vec!["help"], "Usage: help"),
            (alloc::vec!["--help"], "Usage: help"),
        ] {
            let mut context = HelpContext {
                output: alloc::string::String::new(),
                ..Default::default()
            };
            let mut options = getargs::Options::new(arguments.into_iter());
            {
                let mut future = core::pin::pin!(super::dispatch_user_command(
                    resolve_user_command("help").expect("help must be registered"),
                    &mut context,
                    &mut options,
                    ""
                ));
                assert!(matches!(
                    future
                        .as_mut()
                        .poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(Ok(()))
                ));
            }
            assert!(context.output.contains(expected), "{}", context.output);
            if expected == xila::internationalization::t!("help.built_in_commands_title") {
                for name in ["help", "exit", "ls"] {
                    assert!(context.output.lines().any(|line| line == name));
                }
                for name in FILE_UTILITIES {
                    assert_eq!(
                        context.output.lines().any(|line| line == name),
                        cfg!(feature = "file-utilities")
                    );
                }
                #[cfg(feature = "network")]
                for name in ["web_request", "dns_resolve", "ping", "ip"] {
                    assert!(context.output.lines().any(|line| line == name));
                }
                #[cfg(not(feature = "network"))]
                for name in ["web_request", "dns_resolve", "ping", "ip"] {
                    assert!(!context.output.lines().any(|line| line == name));
                }
            }
        }
    }

    #[test]
    fn help_rejects_extra_arguments_and_unknown_options() {
        use core::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        for arguments in [["ls", "extra"], ["--unknown", ""]] {
            let mut context = HelpContext {
                output: alloc::string::String::new(),
                ..Default::default()
            };
            let arguments = arguments
                .into_iter()
                .filter(|argument| !argument.is_empty());
            let mut options = getargs::Options::new(arguments);
            let mut future = core::pin::pin!(super::dispatch_user_command(
                resolve_user_command("help").expect("help must be registered"),
                &mut context,
                &mut options,
                ""
            ));
            assert!(matches!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Err(_))
            ));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn help_discovers_mounted_executables_and_ignores_nonexecutable_entries() {
        use xila::{
            executable::mount_executables,
            file_system::{AccessFlags, CreateFlags, Flags},
            virtual_file_system::{Directory, File},
        };
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;
        let vfs = &executable_context.virtual_file_system;
        let task = executable_context
            .task_manager
            .get_current_task_identifier()
            .await;
        Directory::create(vfs, task, "/help_test").await.unwrap();
        Directory::create(vfs, task, "/help_test/subdirectory")
            .await
            .unwrap();
        let file = File::open(
            vfs,
            task,
            "/help_test/plain_file",
            Flags::new(AccessFlags::Write, Some(CreateFlags::Create), None),
        )
        .await
        .unwrap();
        file.close(vfs).await.unwrap();
        mount_executables!(
            executable_context,
            vfs,
            task,
            &[("/help_test/tool", crate::ShellExecutable)]
        )
        .await
        .unwrap();
        let mut context = HelpContext {
            executable_context: Some(executable_context),
            task: Some(task),
            ..Default::default()
        };
        let paths = "/help_missing:/help_test";
        let mut options = getargs::Options::new([].into_iter());
        super::dispatch_user_command(
            resolve_user_command("help").unwrap(),
            &mut context,
            &mut options,
            paths,
        )
        .await
        .unwrap();
        assert!(
            context.output.lines().any(|line| line == "tool"),
            "{}",
            context.output
        );
        assert!(!context.output.contains("plain_file"));
        assert!(!context.output.contains("subdirectory"));
        context.output.clear();
        let mut options = getargs::Options::new(["tool"].into_iter());
        super::dispatch_user_command(
            resolve_user_command("help").unwrap(),
            &mut context,
            &mut options,
            paths,
        )
        .await
        .unwrap();
        assert!(context.output.contains(xila::internationalization::t!(
            "help.external_executable_description"
        )));
        for (command, status) in [("missing", 127), ("plain_file", 126), ("subdirectory", 127)] {
            let mut options = getargs::Options::new([command].into_iter());
            let error = super::dispatch_user_command(
                resolve_user_command("help").unwrap(),
                &mut context,
                &mut options,
                paths,
            )
            .await
            .unwrap_err();
            assert_eq!(error.command_status(), status);
        }
    }

    #[test]
    fn boolean_commands_resolve_without_os_services_or_output() {
        use core::{
            future::Future,
            task::{Context, Poll, Waker},
        };

        for (name, succeeds) in [("true", true), ("false", false)] {
            let kind = resolve_user_command(name).expect("boolean command must be a builtin");
            let mut context = HelpContext {
                output: alloc::string::String::new(),
                ..Default::default()
            };
            // Both commands ignore operands and options, as POSIX specifies.
            let mut options = getargs::Options::new(["--ignored", "operand"].into_iter());
            {
                let mut future = core::pin::pin!(super::dispatch_user_command(
                    kind,
                    &mut context,
                    &mut options,
                    ""
                ));
                let mut task_context = Context::from_waker(Waker::noop());
                let Poll::Ready(result) = future.as_mut().poll(&mut task_context) else {
                    panic!("boolean commands must complete immediately");
                };
                assert_eq!(result.is_ok(), succeeds);
                if let Err(error) = result {
                    assert_eq!(core::num::NonZeroUsize::from(error).get(), 1);
                }
            }
            assert!(context.output.is_empty());
        }
    }

    #[test]
    fn resolves_all_supported_user_commands() {
        assert!(matches!(
            resolve_user_command("exit"),
            Some(UserCommandKind::Exit)
        ));
        assert!(matches!(
            resolve_user_command("cd"),
            Some(UserCommandKind::ChangeDirectory)
        ));
        assert!(matches!(
            resolve_user_command("echo"),
            Some(UserCommandKind::Echo)
        ));
        assert!(matches!(
            resolve_user_command("ls"),
            Some(UserCommandKind::List)
        ));
        assert!(matches!(
            resolve_user_command("clear"),
            Some(UserCommandKind::Clear)
        ));
        assert!(matches!(
            resolve_user_command("cat"),
            Some(UserCommandKind::Concatenate)
        ));
        assert!(matches!(
            resolve_user_command("stat"),
            Some(UserCommandKind::Statistics)
        ));
        assert!(matches!(
            resolve_user_command("mkdir"),
            Some(UserCommandKind::CreateDirectory)
        ));
        assert!(matches!(
            resolve_user_command("export"),
            Some(UserCommandKind::SetEnvironmentVariable)
        ));
        assert!(matches!(
            resolve_user_command("unset"),
            Some(UserCommandKind::RemoveEnvironmentVariable)
        ));
        assert!(matches!(
            resolve_user_command("rm"),
            Some(UserCommandKind::RemoveFile)
        ));
        assert!(matches!(
            resolve_user_command("rmdir"),
            Some(UserCommandKind::RemoveDirectory)
        ));
        #[cfg(feature = "network")]
        assert!(matches!(
            resolve_user_command("web_request"),
            Some(UserCommandKind::WebRequest)
        ));
        #[cfg(feature = "network")]
        assert!(matches!(
            resolve_user_command("dns_resolve"),
            Some(UserCommandKind::DnsResolve)
        ));
        #[cfg(feature = "network")]
        assert!(matches!(
            resolve_user_command("ping"),
            Some(UserCommandKind::Ping)
        ));
        #[cfg(feature = "network")]
        assert!(matches!(
            resolve_user_command("ip"),
            Some(UserCommandKind::Ip)
        ));
        #[cfg(not(feature = "network"))]
        {
            assert!(resolve_user_command("web_request").is_none());
            assert!(resolve_user_command("dns_resolve").is_none());
            assert!(resolve_user_command("ping").is_none());
            assert!(resolve_user_command("ip").is_none());
        }
        assert!(matches!(
            resolve_user_command("pwd"),
            Some(UserCommandKind::PrintWorkingDirectory)
        ));
        assert!(matches!(
            resolve_user_command("printenv"),
            Some(UserCommandKind::PrintEnvironmentVariable)
        ));
        assert!(matches!(
            resolve_user_command("which"),
            Some(UserCommandKind::Which)
        ));
        assert!(matches!(
            resolve_user_command("chmod"),
            Some(UserCommandKind::Chmod)
        ));
        assert!(matches!(
            resolve_user_command("touch"),
            Some(UserCommandKind::Touch)
        ));
        assert!(matches!(
            resolve_user_command("realpath"),
            Some(UserCommandKind::Realpath)
        ));
        assert!(matches!(
            resolve_user_command("mv"),
            Some(UserCommandKind::Move)
        ));
        assert!(resolve_user_command("unknown").is_none());
    }

    #[test]
    fn file_utilities_follow_their_feature() {
        for name in FILE_UTILITIES {
            assert_eq!(
                resolve_user_command(name).is_some(),
                cfg!(feature = "file-utilities"),
                "{name}"
            );
        }
    }
}
