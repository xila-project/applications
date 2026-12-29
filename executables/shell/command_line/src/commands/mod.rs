mod authentication;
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
pub(crate) mod paths;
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

#[cfg(feature = "account-commands")]
use crate::accounts;
use crate::{CommandContext, Error, Result};
use alloc::{boxed::Box, string::String};
use core::{
    future::{Future, ready},
    num::NonZeroUsize,
    pin::Pin,
    slice,
};

pub(crate) use interrupt::{STOPPED_STATUS, StopRequest};

pub(crate) type Options<'a> = getargs::Options<&'a str, Arguments<'a>>;

/// The arguments after the name of a command. The type has a name, so that
/// `Start` can use it.
pub(crate) struct Arguments<'a>(pub slice::Iter<'a, String>);

impl<'a> Iterator for Arguments<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        self.0.next().map(String::as_str)
    }
}

/// Creates the future of a command in a heap block of its own size. The last
/// argument is the search path.
///
/// One future for all commands would reserve the space of the largest one in
/// each command line (decision records 0074 and 0108).
type Start = for<'b, 'a, 's> fn(
    &'b mut CommandContext<'s>,
    &'b mut Options<'a>,
    &'b str,
) -> Pin<Box<dyn Future<Output = Result<(), Error<'a>>> + 'b>>;

/// How the shell runs a built-in command.
#[derive(Clone, Copy)]
pub(crate) enum Run {
    /// `dispatch` runs the command, and drops it when the task must stop. A
    /// command that must not be dropped at each await point handles the stop
    /// request itself.
    Command {
        start: Start,
        handles_stop_request: bool,
    },
    /// `Shell::account_command` runs the command, without `dispatch`.
    #[cfg(feature = "account-commands")]
    Account(accounts::Command),
    /// `Shell::sudo` runs the command, without `dispatch`.
    Sudo,
}

pub(crate) struct Builtin {
    pub name: &'static str,
    pub help: &'static str,
    pub run: Run,
}

impl Builtin {
    const fn new(name: &'static str, help: &'static str, start: Start) -> Self {
        let run = Run::Command {
            start,
            handles_stop_request: false,
        };
        Self { name, help, run }
    }

    /// A command that handles the stop request itself. The entry gives the reason.
    #[cfg(any(
        feature = "factory-reset",
        feature = "mqtt-command",
        feature = "wifi-command"
    ))]
    const fn handling_stop_request(name: &'static str, help: &'static str, start: Start) -> Self {
        let run = Run::Command {
            start,
            handles_stop_request: true,
        };
        Self { name, help, run }
    }

    pub(crate) fn find(name: &str) -> Option<&'static Self> {
        BUILTINS.iter().find(|builtin| builtin.name == name)
    }
}

/// The built-in commands, in the order of `help`. A new command needs its
/// module and one entry here.
pub(crate) static BUILTINS: &[Builtin] = &[
    Builtin::new(
        "true",
        "Usage: true\nReturn success without output.",
        |_, _, _| Box::pin(ready(Ok(()))),
    ),
    Builtin::new(
        "false",
        "Usage: false\nReturn status 1 without output.",
        |_, _, _| Box::pin(ready(Err(Error::ExitStatus(NonZeroUsize::MIN)))),
    ),
    Builtin::new("exit", exit::ExitArguments::HELP, |context, options, _| {
        Box::pin(exit::execute(context, options))
    }),
    Builtin::new(
        "poweroff",
        power::PoweroffArguments::HELP,
        |context, options, _| {
            Box::pin(power::execute(
                context,
                options,
                xila::lifecycle::Action::PowerOff,
            ))
        },
    ),
    Builtin::new(
        "reboot",
        power::RebootArguments::HELP,
        |context, options, _| {
            Box::pin(power::execute(
                context,
                options,
                xila::lifecycle::Action::Restart,
            ))
        },
    ),
    // An erase that started runs to its end and restarts the device.
    #[cfg(feature = "factory-reset")]
    Builtin::handling_stop_request(
        "reset",
        reset::ResetArguments::HELP,
        |context, options, _| Box::pin(reset::execute(context, options)),
    ),
    Builtin::new(
        "cd",
        change_directory::ChangeDirectoryArguments::HELP,
        |context, options, _| Box::pin(change_directory::execute(context, options)),
    ),
    Builtin::new(
        "echo",
        "Usage: echo [TEXT]...\nPrint text and expand environment variables.",
        |context, options, _| Box::pin(echo::execute(context, options)),
    ),
    Builtin::new("ls", list::ListArguments::HELP, |context, options, _| {
        Box::pin(list::execute(context, options))
    }),
    Builtin::new("ln", ln::LINK_HELP, |context, options, _| {
        Box::pin(ln::link(context, options))
    }),
    Builtin::new("readlink", ln::READ_LINK_HELP, |context, options, _| {
        Box::pin(ln::read_link(context, options))
    }),
    Builtin::new(
        "clear",
        clear::ClearArguments::HELP,
        |context, options, _| Box::pin(clear::execute(context, options)),
    ),
    #[cfg(feature = "crash-command")]
    Builtin::new(
        "crash",
        crash::CrashArguments::HELP,
        |context, options, _| Box::pin(crash::execute(context, options)),
    ),
    Builtin::new(
        "cat",
        "Usage: cat [FILE]...\nPrint file contents.",
        |context, options, _| Box::pin(concatenate::execute(context, options)),
    ),
    #[cfg(feature = "gpio-command")]
    Builtin::new("gpio", gpio::GpioArguments::HELP, |context, options, _| {
        Box::pin(gpio::execute(context, options))
    }),
    #[cfg(feature = "file-utilities")]
    Builtin::new(
        "grep",
        "Usage: grep PATTERN [FILE]...\nPrint lines containing the literal pattern; read standard input when no file is given or FILE is -.",
        |context, options, _| Box::pin(grep::execute(context, options)),
    ),
    Builtin::new(
        "stat",
        statistics::StatisticsArguments::HELP,
        |context, options, _| Box::pin(statistics::execute(context, options)),
    ),
    #[cfg(feature = "process-control")]
    Builtin::new(
        "processes",
        processes::ListArguments::HELP,
        |context, options, _| Box::pin(processes::list(context, options)),
    ),
    #[cfg(feature = "process-control")]
    Builtin::new(
        "stop",
        processes::StopArguments::HELP,
        |context, options, _| Box::pin(processes::stop(context, options)),
    ),
    Builtin::new(
        "mkdir",
        directory::DirectoryCreateArguments::HELP,
        |context, options, _| Box::pin(directory::create(context, options)),
    ),
    Builtin::new(
        "export",
        environment_variables::SetEnvironmentVariableArguments::HELP,
        |context, options, _| Box::pin(environment_variables::set(context, options)),
    ),
    Builtin::new(
        "unset",
        environment_variables::RemoveEnvironmentVariableArguments::HELP,
        |context, options, _| Box::pin(environment_variables::remove(context, options)),
    ),
    Builtin::new(
        "rm",
        directory::FileRemoveArguments::HELP,
        |context, options, _| Box::pin(directory::remove_file(context, options)),
    ),
    Builtin::new(
        "rmdir",
        directory::DirectoryRemoveArguments::HELP,
        |context, options, _| Box::pin(directory::remove(context, options)),
    ),
    #[cfg(feature = "network")]
    Builtin::new(
        "web_request",
        "Usage: web_request [-h HEADER] [-m METHOD] [-b BODY] [-f BODY_FILE] URL\nSend an HTTP request.",
        |context, options, _| Box::pin(web_request::execute(context, options)),
    ),
    #[cfg(feature = "network")]
    Builtin::new(
        "dns_resolve",
        dns::DnsResolveArguments::HELP,
        |context, options, _| Box::pin(dns::execute(context, options)),
    ),
    #[cfg(feature = "network")]
    Builtin::new("ping", ping::PingArguments::HELP, |context, options, _| {
        Box::pin(ping::execute(context, options))
    }),
    #[cfg(feature = "network")]
    Builtin::new("ip", ip::IpArguments::HELP, |context, options, _| {
        Box::pin(ip::execute(context, options))
    }),
    Builtin::new(
        "pwd",
        "Usage: pwd\nPrint the current directory.",
        |context, options, _| Box::pin(print_working_directory::execute(context, options)),
    ),
    Builtin::new(
        "realpath",
        realpath::RealpathArguments::HELP,
        |context, options, _| Box::pin(realpath::execute(context, options)),
    ),
    Builtin::new(
        "printenv",
        environment_variables::GetEnvironmentVariableArguments::HELP,
        |context, options, _| Box::pin(environment_variables::print(context, options)),
    ),
    Builtin::new(
        "which",
        which::WhichArguments::HELP,
        |context, options, paths| Box::pin(which::execute(context, options, paths)),
    ),
    #[cfg(feature = "file-utilities")]
    Builtin::new(
        "wc",
        word_count::WordCountArguments::HELP,
        |context, options, _| Box::pin(word_count::execute(context, options)),
    ),
    #[cfg(feature = "file-utilities")]
    Builtin::new("head", head::HeadArguments::HELP, |context, options, _| {
        Box::pin(head::execute(context, options))
    }),
    #[cfg(feature = "file-utilities")]
    Builtin::new("tail", tail::TailArguments::HELP, |context, options, _| {
        Box::pin(tail::execute(context, options))
    }),
    #[cfg(feature = "time-zone-command")]
    Builtin::new(
        "time_zone",
        time_zone::TimeZoneArguments::HELP,
        |context, options, _| Box::pin(time_zone::execute(context, options)),
    ),
    // It turns the terminal echo on again after the password input.
    #[cfg(feature = "wifi-command")]
    Builtin::handling_stop_request("wifi", wifi::WifiArguments::HELP, |context, options, _| {
        Box::pin(wifi::execute(context, options))
    }),
    // It erases the password from the memory.
    #[cfg(feature = "mqtt-command")]
    Builtin::handling_stop_request("mqtt", mqtt::MqttArguments::HELP, |context, options, _| {
        Box::pin(mqtt::execute(context, options))
    }),
    Builtin::new(
        "help",
        help::HelpArguments::HELP,
        |context, options, paths| Box::pin(help::execute(context, options, paths)),
    ),
    #[cfg(feature = "file-utilities")]
    Builtin::new("tree", tree::TreeArguments::HELP, |context, options, _| {
        Box::pin(tree::execute(context, options))
    }),
    #[cfg(feature = "file-utilities")]
    Builtin::new("find", find::FindArguments::HELP, |context, options, _| {
        Box::pin(find::execute(context, options))
    }),
    Builtin::new("mv", mv::MoveArguments::HELP, |context, options, _| {
        Box::pin(mv::execute(context, options))
    }),
    Builtin::new("cp", cp::CopyArguments::HELP, |context, options, _| {
        Box::pin(cp::execute(context, options))
    }),
    Builtin::new(
        "sleep",
        sleep::SleepArguments::HELP,
        |context, options, _| Box::pin(sleep::execute(context, options)),
    ),
    Builtin::new(
        "chmod",
        chmod::ChmodArguments::HELP,
        |context, options, _| Box::pin(chmod::execute(context, options)),
    ),
    #[cfg(feature = "log-command")]
    Builtin::new("log", log::LogArguments::HELP, |context, options, _| {
        Box::pin(log::execute(context, options))
    }),
    Builtin::new("touch", touch::HELP, |context, options, _| {
        Box::pin(touch::execute(context, options))
    }),
    #[cfg(feature = "time-commands")]
    Builtin::new("date", date::DateArguments::HELP, |context, options, _| {
        Box::pin(date::execute(context, options))
    }),
    #[cfg(feature = "time-commands")]
    Builtin::new(
        "real_time_clock",
        real_time_clock::RealTimeClockArguments::HELP,
        |context, options, _| Box::pin(real_time_clock::execute(context, options)),
    ),
    #[cfg(feature = "time-commands")]
    Builtin::new(
        "uptime",
        uptime::UptimeArguments::HELP,
        |context, options, _| Box::pin(uptime::execute(context, options)),
    ),
    #[cfg(feature = "account-commands")]
    Builtin {
        name: "passwd",
        help: accounts::PASSWORD.help,
        run: Run::Account(accounts::Command::Password),
    },
    #[cfg(feature = "account-commands")]
    Builtin {
        name: "id",
        help: accounts::IDENTITY.help,
        run: Run::Account(accounts::Command::Identity),
    },
    #[cfg(feature = "account-commands")]
    Builtin {
        name: "groups",
        help: accounts::GROUPS.help,
        run: Run::Account(accounts::Command::Groups),
    },
    Builtin {
        name: "sudo",
        help: "Usage: sudo [-u USER] COMMAND [ARGUMENT]...\nRun a command as root, or as USER, after entering your password. Only members of the sudo group may use it, from a terminal that can hide the password. External commands must be in /applications/executables. Commands run with a fixed, minimal environment. The time_zone and account built-ins are supported when enabled. WebAssembly guests do not run under sudo.",
        run: Run::Sudo,
    },
];

/// Run one built-in command until it ends or until its task must stop.
///
/// A stop request drops the command. The drop closes its files, directories,
/// sockets and device nodes, and a closed device node cancels its request. The
/// file system keeps what the command wrote before, for example the first part
/// of a copy.
pub(crate) async fn dispatch<'a>(
    start: Start,
    handles_stop_request: bool,
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
    paths: &str,
) -> Result<(), Error<'a>> {
    let stop = if handles_stop_request {
        StopRequest::default()
    } else {
        context.stop_request()
    };
    let result = {
        let mut command = start(context, options, paths);
        stop.unless(command.as_mut()).await
    }
    .unwrap_or(Err(Error::ExitStatus(STOPPED_STATUS)));

    match result {
        Err(Error::ArgumentParsing(error)) if error.is_help() || error.is_version() => {
            context.write_out_fmt(format_args!("{error}\n")).await?;
            Ok(())
        }
        result => result,
    }
}

fn check_no_more_options(options: &mut Options<'_>) -> Result<()> {
    if Ok(None) != options.next_opt() {
        return Err(crate::Error::InvalidOption);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Builtin;
    #[cfg(feature = "network")]
    use crate::execution::tests::shell_with;
    use crate::execution::tests::{contents, run, shell};
    #[cfg(feature = "network")]
    use alloc::{format, string::ToString};
    use core::{
        future::{Future, poll_fn},
        pin::pin,
        task::Poll,
    };
    use xila::{executable::mount_executables, internationalization::t, task};

    const FILE_UTILITIES: [&str; 6] = ["find", "grep", "head", "tail", "tree", "wc"];
    const NETWORK_COMMANDS: [&str; 4] = ["web_request", "dns_resolve", "ping", "ip"];

    #[cfg(feature = "network")]
    #[task::test]
    async fn network_commands_report_a_missing_network_manager() {
        let mut shell = shell().await;
        for line in ["dns_resolve example.org", "ping example.org"] {
            assert!(matches!(
                run(&mut shell, line).await,
                Err(crate::Error::NetworkUnavailable)
            ));
        }
        assert_eq!(
            crate::Error::NetworkUnavailable.to_string(),
            t!("errors.network_unavailable")
        );
    }

    #[cfg(feature = "network")]
    #[task::test]
    async fn network_commands_report_no_available_network_interface() {
        let mut shell = shell_with(testing::initialize(false, true).await).await;
        for line in ["dns_resolve -a example.org", "ping example.org"] {
            run(&mut shell, line).await.unwrap();
        }
        let message = t!("dns.errors.no_network_interface", arg0 = "example.org");
        assert_eq!(
            contents(&shell, "/shell-output").await,
            format!("{message}\n{message}\n")
        );
    }

    #[task::test]
    async fn sleep_yields_then_completes_without_output() {
        let mut shell = shell().await;
        {
            let mut future = pin!(run(&mut shell, "sleep 5ms"));
            let start = std::time::Instant::now();
            poll_fn(|context| {
                assert!(future.as_mut().poll(context).is_pending());
                Poll::Ready(())
            })
            .await;
            future.await.unwrap();
            // Embassy truncates its clock to microseconds; allow for that rounding.
            assert!(start.elapsed() >= core::time::Duration::from_millis(4));
        }
        run(&mut shell, "sleep 0").await.unwrap();
        assert!(contents(&shell, "/shell-output").await.is_empty());
    }

    #[task::test]
    async fn sleep_and_help_refuse_wrong_arguments() {
        let mut shell = shell().await;
        assert!(matches!(
            run(&mut shell, "sleep 1.5s").await,
            Err(crate::Error::InvalidSleepDuration)
        ));
        for line in ["help ls extra", "help --unknown"] {
            assert!(
                matches!(
                    run(&mut shell, line).await,
                    Err(crate::Error::ArgumentParsing(_))
                ),
                "{line}"
            );
        }
    }

    #[cfg(feature = "file-utilities")]
    #[task::test]
    async fn cat_and_grep_refuse_options() {
        let mut shell = shell().await;
        for line in ["cat -n /missing", "grep pattern -i /missing"] {
            assert!(
                matches!(
                    run(&mut shell, line).await,
                    Err(crate::Error::InvalidOption)
                ),
                "{line}"
            );
        }
    }

    #[task::test]
    async fn help_discovers_mounted_executables_and_ignores_nonexecutable_entries() {
        let mut shell = shell().await;
        for line in ["mkdir /help_test", "mkdir /help_test/subdirectory"] {
            run(&mut shell, line).await.unwrap();
        }
        mount_executables!(
            shell.context,
            shell.context.virtual_file_system,
            shell.task,
            &[("/help_test/tool", crate::ShellExecutable)]
        )
        .await
        .unwrap();
        for line in [
            "touch /help_test/plain_file",
            "export PATH=/help_missing:/help_test",
            "help",
            "help tool",
        ] {
            assert_eq!(shell.execute_line(line).await.unwrap(), 0, "{line}");
        }
        let output = contents(&shell, "/shell-output").await;
        assert!(output.lines().any(|line| line == "tool"), "{output}");
        assert!(!output.contains("plain_file"));
        assert!(!output.contains("subdirectory"));
        assert!(output.contains(t!("help.external_executable_description")));
        for (line, status) in [
            ("help missing", 127),
            ("help plain_file", 126),
            ("help subdirectory", 127),
        ] {
            assert_eq!(shell.execute_line(line).await.unwrap(), status, "{line}");
        }
    }

    #[test]
    fn optional_commands_follow_their_feature() {
        for (names, enabled) in [
            (&FILE_UTILITIES[..], cfg!(feature = "file-utilities")),
            (&NETWORK_COMMANDS[..], cfg!(feature = "network")),
        ] {
            for name in names {
                assert_eq!(Builtin::find(name).is_some(), enabled, "{name}");
            }
        }
    }
}
