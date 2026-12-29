# Command-line shell

The shell runs built-in commands and native or WebAssembly executables through Xila's task and virtual filesystem APIs. Its parser supports `no_std` and introduces no additional dependencies.

Run a VFS script with `shell -s PATH`; relative paths use the shell's current directory. `shell -c COMMAND` continues to parse one explicit command string, and other already-separated executable arguments remain literal. Script lines use the same parser and commands as interactive input, including chaining, redirection, expansion, comments, quoting and escaping.

## Factory reset

The optional `factory-reset` Cargo feature adds `reset --factory` and
enables Core's `recovery` feature. Run the command from a root shell, then
type `yes` and press Enter. Standard input must be a terminal. Where
the shell executable is installed in the sudo command directory, use
`sudo command_line_shell -c 'reset --factory'`.

Factory reset erases local accounts, personal data, saved crash reports and
Wi-Fi settings. It keeps mounted file systems and installed applications.
The device restarts to the first-account screen. If the reset stops early,
run it again to finish. If it completes and the restart request fails,
restart the device manually.

Enable this feature only in firmware that never mounts a file system after
boot and supports restart. Use firmware recovery at boot on other boards.

## GPIO command

The optional `gpio-command` Cargo feature adds `gpio`. It operates line nodes
under `/devices/gpio` with the `CONFIGURE` control command of Core and binary
one-byte reads and writes.

| Command | Effect |
|---|---|
| `gpio read LINE [--pull up\|down]` | Configures the line as input, prints `0` or `1`, and closes the node. |
| `gpio write LINE 0\|1` | Configures the line as output and holds the level until the command stops. |

A line returns to high impedance when its last descriptor closes, so
`gpio write` keeps the node open until Control+C or another stop request ends
the command. Without the `terminal-interrupt` feature, a line of standard input
(Enter or Control+C) stops it too. Each node accepts one opening; a second open
fails while the line is held.

"Failed to send the control command" with an input/output error means that the
controller refused the request, for example a pull resistor that the line does
not have, or a line that another driver uses.

## Log command

The optional `log-command` Cargo feature adds `log`. It reads the device node
`/devices/log`, which the firmware mounts when it keeps a log ring buffer.

| Command | Effect |
|---|---|
| `log` | Prints the kept lines. |
| `log --follow` | Prints the kept lines, then new ones. Press Enter to stop. |
| `log --level warning` | Prints warnings and errors only. |
| `log --levels` | Prints the console level and the ring level. |
| `log --console-level debug` | Sets the console level. |
| `log --ring-level debug` | Sets the ring level. |
| `log --clear` | Removes the kept lines. |

Members of the `sudo` group can read the lines. Only `root` can set a level or
remove the lines. `--follow` reads the node four times each second.

## MQTT command

The optional `mqtt-command` Cargo feature adds `mqtt`. It uses the device
`/devices/network/mqtt_client`, which the firmware mounts with the `mqtt`
feature of Core.

| Command | Effect |
|---|---|
| `mqtt publish HOST TOPIC [MESSAGE]` | Sends one message, waits for its result, then ends the session. |
| `mqtt subscribe HOST FILTER` | Prints the topic and the payload of each message. Press Enter to stop. |

With a quality above 0, `mqtt publish` waits without a limit when the broker
answers the keep-alive packets but does not confirm the message.

| Option | Effect |
|---|---|
| `-p`, `--port` | Selects the port. The default is 1883, or 8883 with `--tls`. |
| `-s`, `--tls` | Connects with Transport Layer Security. |
| `-q`, `--quality` | Selects the quality of service, 0 to 2. The default is 0. |
| `-r`, `--retain` | Asks the broker to keep the message (`publish` only). |
| `-c`, `--count` | Stops after this number of messages (`subscribe` only). |
| `-i`, `--identifier` | Selects the client identifier. By default, the broker selects one. |
| `-u`, `--user` | Selects the user name. |
| `--password-file` | Reads the password from the first line of a file. |

There is no option for the password itself, because arguments appear in the
history and in task listings. The command prints a payload without a change,
as `cat` does.

With quality 1 or 2, `publish` succeeds only when the broker confirmed the
message. With quality 0, it succeeds when the device sent the message, and the
broker can still lose it. When the session ends before that, `publish` fails, and
the broker can have the message or not. When the broker refuses the filter,
`subscribe` fails with a message about the rights of the user.

## Interactive editing

The `line-editing`, `history` and `completion` Cargo features are enabled by
default. History and completion each enable line editing.

### With line editing

Use Left, Right, Home and End to move the cursor. Backspace and Delete remove
the character before or after the cursor. Ctrl+A and Ctrl+E move to the start
and end of the line. Ctrl+U and Ctrl+K remove text before and after the cursor.
Ctrl+W removes the preceding word. Ctrl+D deletes the character under the
cursor and ends input on an empty line.

Input that is not valid UTF-8 is refused with a bell. Backspace and the other
editing keys still work on a refused line, and Enter refuses the line with an
invalid UTF-8 message instead of running it.

The terminal editor accepts up to 512 bytes per command. The shell discards
an overlong command on Enter.

The shell redraws the line with relative cursor movement, so a line that wraps
past the bottom row still redraws correctly once the screen scrolls. It
assumes an 80 column terminal, because no device control reports the terminal
size yet. Display width is measured per character: East Asian Wide and
Fullwidth characters take two columns and combining marks take none, from a
small table that covers the common CJK, Hangul and fullwidth ranges, the
East Asian Wide subranges of the emoji blocks (the text presentation emoji
are Neutral and take one column), and the combining diacritical marks;
rarer wide or combining characters count as one column.

### Without line editing

The shell reads lines from standard input with the device's existing settings.
An input device with a line discipline, such as Platforms' shared
`TerminalInputDevice`, handles backspace. The device's line capacity and the
shell's 4096-byte input limit (`MAX_INPUT_BYTES`) both apply. Cursor keys have
no effect in the shell, and Tab does not trigger completion.

## Command history

With `history` enabled, Up and Down recall commands from this session. Down
past the newest command restores the line you were editing. History defaults
to eight commands. Set the `XILA_SHELL_HISTORY_CAPACITY` environment variable
before launching the shell to select a capacity from 0 to 32. A capacity of 0
disables history. The shell omits blank lines and consecutive duplicate
commands from history.

## Executable search

Set the task's colon-separated search path with the shell's `export` command.

```sh
export PATH=/system/executables:/applications/executables
printenv PATH
```

Espressif firmware starts with both directories in this order. The native
and browser examples use `/applications/executables`. The Nano 33 BLE uses
`/system/executables` and adds `/applications/executables` when it enables `native-dev` or
`native-linked`.

Rename the `Paths` environment variable to `PATH` in scripts and platform
startup code. The shell reads `PATH` from its task environment.

- A command name without a slash uses the directories in `PATH` in order.
  Empty, invalid and relative entries are ignored. Duplicate directories
  are checked in order. An unset or empty `PATH` searches no directories.
  To search the current directory by name, put its absolute path in `PATH`.
- A command that contains a slash uses that path directly. A relative path
  such as `./tool` starts in the shell's current directory.
- Built-in commands take precedence over executables with the same name.
  `which` identifies built-ins and prints the resolved path of an external
  command. `help COMMAND` uses the same lookup rules.
- The shell checks each candidate's file kind and execute permission through
  the virtual filesystem. A directory, missing entry or rejected candidate
  does not stop the search. The first eligible executable wins. The loader
  verifies the file format and applies launch permissions when it starts the
  executable. A launch failure does not restart the search.
- Status 127 means no command was found. Status 126 means execution permission
  was denied, an explicit path named an unsupported file kind, or the loader
  could not start the command. Other lookup errors include the filesystem
  diagnostic and return 1. A successful lookup in a later directory takes
  precedence over earlier errors. If lookup fails, the shell reports the
  first permission or filesystem error it encountered, if any.
- The shell reads `PATH` for each command. A foreground `export` or `unset`
  takes effect on the next command. Executables, pipeline stages and
  background lists inherit the task environment when they start.
  A launched script uses the same lookup and retains its own changes.

Lookup borrows the entries from the environment value and builds one
candidate path at a time. It checks metadata directly. `help` without an
argument and Tab completion list directory entries to discover names. Both
omit commands in directories that allow traversal but deny listing. A known
command name can still resolve in such a directory.

See the [executable search design decision](../../../documentation/decisions/0022-look-up-executables-directly.md).

## Tab completion

With `completion` enabled, press Tab to complete the command name or the
current component of a path.
The shell searches built-in commands and executable entries in `PATH` for a
command name. It searches the named directory or the current directory for a
path. The graphical terminal's completion button beside Send sends a Tab
when line editing is active. The editor ignores that Tab when `completion`
is disabled.

One match completes the word. If several matches share a prefix, the first
Tab fills in that prefix, replacing only the text before the cursor. Press Tab
again to list up to 12 matches. The list reports the number of additional
matches collected. If nothing matches, the shell rings the bell and leaves the
line as typed. Tab is also ignored inside a comment, on a variable or inside
an operator. If the search reaches its time, directory, entry or memory
limit, the list can be incomplete and the shell leaves the word as typed.

## Composing commands

```sh
export NAME='hello world'; echo "$NAME"
echo first > /temporary/example; echo second >> /temporary/example
cat < /temporary/example | wc -l
missing-command 2> /temporary/errors || echo recovered
long-running-command > /temporary/result & echo foreground
```

`|` binds more tightly than `&&` and `||`. The conditional operators have equal precedence and evaluate left to right. `;` separates sequential command lists; `&` starts the preceding conditional list in a background task. Operators do not need surrounding spaces. Redirections belong to a single command, are applied left to right, and override its pipeline endpoint when they target the same stream.

- `< path` reads standard input from a file.
- `> path` creates or truncates standard output; `>> path` appends.
- `2> path` and `2>> path` redirect standard error.
- `cat` and `wc` consume standard input when no file is given, or when a file argument is `-`. Other built-ins retain their existing input interfaces.

A zero exit status means success. Lookup and launch failures use the statuses under [Executable search](#executable-search). Other built-in failures return 1. A built-in that a stop request ends returns 130, except `mqtt`, `passwd` and the password input of `sudo`. If a stop request prevents the next command, the status is also 130. Malformed source passed to `shell -c` or a script returns 2. External executable statuses are preserved within 0-255. A pipeline returns its last stage's status and waits for every stage. `true` and `false` provide status 0 and 1. `$?` expands to the preceding foreground status; successfully launching a background list sets it to zero. Script command failures continue by default; the script returns the final executed command's status. Syntax, invalid UTF-8, read and overlong-line errors stop the script with status 2 and identify its path and line. `exit` stops the script and returns the current command status.

Foreground built-ins can change the shell's current directory and environment. A launched shell starts in the caller's inherited `Current_directory`, falling back to `/` when it is absent or invalid. A script keeps directory and environment changes across its lines in the launched shell task; the calling shell keeps its own state. Script source is read from its VFS file, while commands inherit the shell's standard input independently. Pipeline stages and background lists run in child tasks with inherited environments and isolated shell state. Background input is `/devices/standard_io/null`; output and error inherit the shell's streams unless redirected and may interleave with foreground output. Completed background tasks are reaped as new jobs start. Shell exit waits for outstanding jobs; job listing, cancellation and foreground/background switching are separate work.

## Arguments and expansion

Single quotes preserve their contents literally. Double quotes allow variable expansion. A backslash outside single quotes protects the following character; inside double quotes it protects `$`, `"` and `\`. A `#` at a word boundary starts a comment.

`$NAME`, `${NAME}` and `$?` expand when a command is prepared for execution. Names use ASCII letters, digits and underscores, with a letter or underscore first. Missing variables expand to an empty string. Expansion retains one argument per source word, including empty arguments: it does not split variable values on whitespace or interpret their contents as shell operators. Quoted and unquoted fragments can form one word.

Calling the executable with already separated arguments preserves those arguments literally. Use `shell -c 'COMMAND'` explicitly to parse one command string, or `shell -s PATH` for a script file. Interactive input and scripts are parsed one line at a time; both execute a final unterminated line. LF and CRLF line endings are supported. Script lines are limited to 4096 source bytes excluding CRLF. Nested non-interactive shell invocations are limited to four active levels; completed invocations do not consume the limit.

This is a bounded shell language, not a complete POSIX shell. Multiline syntax, substitutions, globbing, subshells, descriptor duplication such as `2>&1`, here-documents and shell assignment syntax are unsupported. Newline characters inside explicit command source currently count as whitespace; use `;` between commands.

## Memory and execution limits

| Resource                                             |      Limit |
| ---------------------------------------------------- | ---------: |
| Source line                                          | 4096 bytes |
| Script line buffer                                   | 4097 bytes including possible CR before LF |
| Tokens per line                                      |        256 |
| Commands per line                                    |         32 |
| Stages per pipeline                                  |          8 |
| Expanded arguments and redirection paths per command | 8192 bytes |
| Buffered formatted output per built-in               | 8192 bytes |
| Buffered bytes per pipe                              |        512 |
| Active background lists per shell                    |          8 |

The lexer borrows word slices and the parser validates one token vector without allocating a syntax tree. Execution allocates expanded words and task state only for the commands being prepared. Pipelines use concurrent tasks and bounded pipes with asynchronous backpressure; they do not collect complete command output in memory. Plain byte output streams directly. These limits bound shell-owned syntax and pipe storage, not allocations performed by individual commands, inherited environment values, executable runtimes or task infrastructure. Nested shell invocations have their own limits.

Duplicated file streams share their position and LittleFS context. Position storage becomes shared only on the first duplication, and duplicated streams reuse the existing LittleFS native cache rather than copying its pointers.

## Command discovery and utilities

Use `help` to list built-ins and executable entries in `PATH`, or
`help COMMAND` for built-in usage. Help does not launch commands.
External commands supply their own usage; names present in multiple search
locations may appear more than once. Built-in names and help use one registry.

Examples:

```text
sleep 2
sleep 250ms
chmod 0640 notes.txt
tree -L 2 /configuration
find /configuration --name settings.toml --type f
realpath ../notes.txt /configuration
cp notes.txt /temporary/notes-copy.txt
help chmod
```

`realpath PATH...` prints canonical absolute paths for existing files and
directories. Relative operands are resolved from the current directory; VFS
metadata checks report missing paths and access errors.

`sleep` accepts one nonnegative integer with `ms`, `s`, `m`, or `h`; omitted
units mean seconds. Fractions, multiple durations, and values exceeding the
underlying timer's u64 nanosecond range are rejected. Waiting yields to other
tasks.

`chmod MODE PATH` accepts octal read/write/execute permissions from `000` through
`777`, optionally with a leading zero. It uses VFS ownership checks. Symbolic
modes, special bits, and recursive changes are unsupported.

On a terminal, `ls`, `find` and `tree` show each control character in a name as a
question mark. In a file or a pipe, the name stays as it is.

`tree` includes hidden entries, skips `.` and `..`, and streams entries in
filesystem order. `-L N` limits levels below the selected directory; `-L 0`
prints only that directory. Default and maximum depth are 32, with paths bounded
to 1024 bytes. Traversal stops and reports filesystem or output errors. It keeps
one directory handle per active level rather than collecting sibling entries.

`find [PATH]` prints matching paths, starting at `PATH` or the current directory.
It includes the starting path when it matches, searches hidden entries, and
skips `.` and `..`. `-n NAME` or `--name NAME` matches an exact entry name;
`-t TYPE` or `--type TYPE` filters by `f` (file), `d` (directory), `c`
(character device), `b` (block device), `p` (pipe), `s` (socket), or `l`
(symbolic link). `-d N` or `--max-depth N` limits levels below the starting
path; the default and maximum are 32. Paths are bounded to 1024 bytes. Missing
or inaccessible paths and errors while reading a directory stop the command
with an error. Traversal streams results and retains at most one directory
handle per active level.

`mv SOURCE DESTINATION` renames a file or directory to the exact destination
path. Relative paths use the current directory. Both paths must belong to the
same mounted filesystem; the command reports the filesystem's rename error if
the source or destination cannot be renamed.

`cp SOURCE DESTINATION` streams a file into a new or truncated destination. If
the destination is an existing directory, the source filename is appended to
it. Directory sources, recursive copies, and copying a file onto itself are
unsupported. The copy uses a fixed 512-byte buffer.

## Time and the real-time clock

`date` prints the current UTC time, the local time when the task's `TZ`
variable holds a POSIX time zone rule string (parsed with `xila-time-zone`, no
IANA table), and the UTC synchronization status and source: unsynchronized,
build date, real-time clock, network, manual or host. `date --set TIME` sets UTC
from an ISO 8601 UTC time such as `2026-11-26T12:34:56Z`; only root may set it,
and a successful set is written back to the real-time clock by the firmware's
write-back task. Set the UTC time from a root login. `date` runs in the
current Shell and `sudo` cannot run it.

`uptime` prints the time since boot, read from the monotonic clock. Timers and
deadlines never use the real-time clock.

`real_time_clock {show|system_to_clock|clock_to_system}` operates the
`/devices/time/real_time_clock` device node. `show` prints the UTC time the
clock holds, or that it holds no valid time. `system_to_clock` sets the clock
from the system UTC time, and `clock_to_system` sets the system UTC time from
the clock (recorded with the real-time clock source); both are root only.

`time_zone` shows the time zone of the current Shell. `time_zone -l` lists the
zone names available in the build. To set the system time zone as root, run
`time_zone VALUE`. A member of the `sudo` group can run
`sudo time_zone VALUE`, for example `sudo time_zone Europe/Paris` when that zone
is available. A POSIX TZ string such as `JST-9` also works.
`sudo` checks the `time_zone` arguments before it asks for the password. It
also refuses to set the time zone with `-u USER` when `USER` is not root.

## File utilities

The default `file-utilities` Cargo feature adds the built-in commands `find`,
`grep`, `head`, `tail`, `tree` and `wc`. A board with little flash memory can
leave them out: disable the default features and select the others that the
board needs. The commands are 16,124 bytes on the Arduino Nano 33 BLE
([Applications #281](https://github.com/xila-project/applications/issues/281)).
Without the feature, `help` and command completion do not show these names.

## Process control

The default `process-control` Cargo feature adds two built-in commands.

- `processes` lists registered tasks in identifier order. Each row has an
  identifier, user and name. The memory column shows `-` because Core does
  not track live memory use by task.
- `stop IDENTIFIER` sends Termination. If the task is still registered after
  one second, it sends Kill and reports that exit is unconfirmed. A stop
  request, for example Control+C, ends the command `stop` during this second,
  and the task then does not get Kill. Only the task owner and root can stop a
  task. A task that does not check for signals stops only when it exits. The
  native applications Activity, Files, Settings and Terminal check for signals.

## Running a command as root

When the device has no account, login first prints an account setup prompt.
Enter a user name, a password, and the password confirmation. The new account
is added to the `sudo` group and the Shell starts its session after creation.

The login reads the user name and the password as UTF-8 text of at most 256
bytes. A line that is not UTF-8 or is too long is read to its end and refused.

`sudo [-u USER] COMMAND [ARGUMENT]...` runs a command as root or as
`USER`. For example, run `sudo package install dev.xila.text-editor`.

- Only members of the `sudo` group may use it. Anyone else is refused
  before any prompt. A root caller is not prompted.
- A target account with login disabled is refused before any prompt. This
  includes requests from root.
- It asks for the caller's own password. Standard input must be a terminal
  whose echo can be turned off: sudo turns it off, reads the attributes back,
  and writes the prompt only once echo is known to be off. A pipe, a file or a
  console without terminal attributes is refused before the prompt. Input that
  ends during the prompt aborts it. The password is never taken from the
  arguments or the environment.
- The password is at most 256 bytes. A longer line is read to its end while
  echo is still off, so that none of it reaches the shell, and refused. If
  reading fails during the prompt, the rest of the line cannot be discarded, so
  the shell ends instead of reading it as a command.
- Account records are readable by root only, so the password is checked in a
  short-lived task of its own that runs as root and runs nothing else.
- The Shell overwrites its password buffer and each input byte after use.
- Each user has at most one attempt in progress, across every shell; a
  concurrent attempt is refused. An attempt counts as a failure from the moment
  its password is read until it succeeds, so interrupting the check cannot hide
  a failure. After 3 failures in a row, the user is locked out for 30 seconds,
  doubled by each further failure up to 5 minutes.
- An external command is an entry of `/applications/executables`, given by name or by
  absolute path (`/applications/executables/NAME`). Relative paths, other
  directories and `..` components are refused before the prompt. The
  caller must have permission to list `/applications/executables`. If the
  directory cannot be opened by the caller, `sudo` returns 127 before prompting.
  `sudo` uses its fixed directory regardless of the caller's environment or
  working directory. If the loader cannot start the command, `sudo` returns
  126.
- `time_zone` and the [account commands](#accounts) are the only supported
  built-ins. A change runs in its own task and needs root. The Shell refuses
  other built-ins before the password prompt.
- The command runs in its own task with the target user and its primary group.
  Its environment is fixed: `User` and `HOME` from the target's account, `Host`
  set to `xila`, `PATH` set to `/applications/executables`, `Sudo_user` set to
  the caller's name, and `Current_directory` set to the target's home if it
  exists, `/` otherwise. The shell's own task keeps the caller's identity.
- WebAssembly guests never run under `sudo`, even when the Wasm runner is the
  command given to it. Core marks the command's task, and every task it starts,
  as running with a granted identity, and the Wasm runtime refuses to start a
  guest in a marked task. The mark cannot be cleared, so it does not depend on
  `Sudo_user`, which only tells the command who ran it. Core also refuses to
  launch a registered file format with another identity.
- Every attempt is logged with the caller, the target user, the command and
  the outcome, with the fields that the caller chooses escaped.
- Successful authentications are not remembered.

## Management by a host

The optional `console-management` Cargo feature lets a host tool or a browser
page sign in without a shell. When a login prompt receives the frame `Hello` of
the console protocol, the shell starts `/applications/executables/transfer`.
The host then signs in with frames, see the
[README of `transfer`](../../transfer/README.md). The prompt comes back at the
end of the session.

Control+C ends the session, and the prompt comes back. The shutdown of the
device ends the session after the request in progress. No prompt follows, and
the shell returns 130. `stop SHELL` signals only the task of the shell, which
waits for the end of the session, shows no prompt and returns 130.

The board must also mount the `transfer` executable with its Cargo feature
`console_management`.

A login prompt discards each other line that starts with `~XC`, the prefix of a
frame. Do not use a user name that contains these characters, or a password that starts
with them.

## Accounts

The default `account-commands` Cargo feature adds commands with the names and the
common options of Linux. Boards with little flash leave it out.

| Command | Function | Root |
|---|---|---|
| `passwd` | Change your password. It first asks for the current one. | No |
| `passwd NAME` | Give an account a new password. This also enables its login. | Yes |
| `passwd -l NAME` | Disable the login of an account and discard its password | Yes |
| `passwd -S NAME` | Print the state: `P` (password), `NP` (no password) or `L` (login disabled) | Yes |
| `id [-u\|-g\|-G] [-n] [NAME]` | Print the user and group identifiers of an account | No |
| `groups [NAME]` | Print the groups of an account | No |

Use `sudo` for a command that needs root, for example `sudo passwd alice`. No
option takes a password. The Shell asks for it as `sudo` does: only on a terminal
that can turn echo off. The current password has the retry limit of `sudo` and
of the login. The Shell checks the options, the right and the names before it
asks. A change that started runs to its end, also after Control+C. The system log
gets the caller, the account and the outcome of each change, but no password.

See [0089](../../../documentation/decisions/0089-manage-accounts-with-linux-commands-in-the-shell.md).

## Wi-Fi

The `wifi-command` Cargo feature adds the `wifi` built-in. It is enabled
by default. To omit it, disable default features and select the other
features your board needs. The command needs a Wi-Fi device in
`/devices/network`.

Run connection changes and profile removal from a root shell. To start
one from a user session, run `sudo /applications/executables/command_line_shell`.

- `wifi scan` lists the networks in range. It can turn on the radio and
  requires write access to the Wi-Fi device. Use a root shell if the
  device denies access.
- `wifi status` shows the radio and connection state. It requires read
  access to the Wi-Fi device.
- `wifi connect NAME` joins a network. Quote a name that contains
  spaces. Scan first to identify the security of the network. When a name
  appears on more than one access point, the command selects a secured one
  before an open one, then one that the radio supports, then the strongest
  one. It does not replace a secured network with an open one. Before it
  connects, it shows the security that it uses, for example `(open)`. A
  radio without WPA2/WPA3 support uses WPA2 on a WPA2/WPA3 network. The
  command sees only the access points that the driver keeps from the scan
  (16 with the Espressif driver). The shell
  reads the password from standard input with terminal echo off. For a
  network absent from the scan results, submit an empty line for an open
  network or a password for WPA2 Personal. The Espressif driver saves a
  successful connection.
- `wifi forget NAME` removes the matching Espressif profile and
  disconnects it if it is active. The driver can still retain the profile
  in memory until the next firmware restart.

## Static IPv4 address

The `static-address` feature (off by default, enables `network`) adds
`ip address set INTERFACE ADDRESS/PREFIX [gateway ADDRESS] [dns ADDRESS]` and
`ip address dhcp INTERFACE`. Both require root. They share validation (`1` to
`30` prefix, host addresses, gateway in network, DNS not loopback), DHCP
fallback and persistence with Settings in
`xila_network_control::static_address`. `set` replaces all IPv4 addresses,
routes and name servers of the interface. Use `ip address` to see the address
and `ip route` to see the gateway. No command shows the name server or the DHCP
state. Without `xila/network_persistent_configuration` or on non-Ethernet/Wi-Fi
interfaces, the command notes that a restart restores the old configuration. A
save failure keeps the new values active and returns an error. There is no
automatic return from a wrong address: use the serial console to correct it.
If a stop request ends the command while the network stack is busy, the
interface can stay without an address and with DHCP off. Run the command again
or restart the device.

Do not enable the feature on a board with Espressif Wi-Fi before
[platforms#764](https://github.com/xila-project/platforms/issues/764) is closed.

## Crash reports

On platforms that enable `crash-command`, use `crash list` to find reports and `crash show latest` to read the latest report. You can give `show` or `export` a report name from the list.

Use `crash export latest` to copy a Base64 report from the terminal. Use `crash export latest --raw > /temporary/report.xcr` to save a binary report. Root and members of the `sudo` group can read reports: the report directory grants the group read and execute, and each report grants it read. Only root can run `crash clear`. `crash` is a built-in command, and `sudo` refuses built-in commands. A member of the `sudo` group opens a root shell with `sudo /applications/executables/command_line_shell`, then runs `crash clear` in that shell.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../../documentation/decisions/0005-per-application-releases.md)
- [0037. Choose the WebAssembly guest stack size per application](../../../documentation/decisions/0037-per-application-guest-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0026. Require root for package and time zone changes](../../../documentation/decisions/0026-require-root-for-system-changes.md)
- [0030. Provide Wi-Fi commands in the command-line shell](../../../documentation/decisions/0030-wifi-shell-built-in.md)
- [0032. Confirm factory reset in the shell and Settings](../../../documentation/decisions/0032-confirm-factory-reset-in-applications.md)
- [0035. Allocate shell command futures when commands run](../../../documentation/decisions/0035-box-shell-command-execution.md)
- [0039. Redraw the changed command line suffix](../../../documentation/decisions/0039-redraw-the-changed-command-line-suffix.md)
- [0048. Box the command line of the interactive shell](../../../documentation/decisions/0048-box-the-interactive-shell-command-line.md)
- [0065. Share the MQTT frames between the guest API and the shell](../../../documentation/decisions/0065-share-the-mqtt-frames-between-guests-and-the-shell.md)
- [0104. Sign in at the login prompt with frames](../../../documentation/decisions/0104-sign-in-at-the-login-prompt-with-frames.md)
- [0105. Stop each shell command at one place](../../../documentation/decisions/0105-stop-each-shell-command-at-one-place.md)
- [0108. Describe each shell command in one table entry](../../../documentation/decisions/0108-describe-each-shell-command-in-one-table-entry.md)

## Interrupting a command

Enable `terminal-interrupt` on the board and in the shell. Press Control+C
to interrupt a foreground command or pipeline in canonical mode. The shell
starts a new prompt line and sets `$?` to 130. Background jobs keep running.
In raw mode, the command receives the byte `0x03` unchanged.

A stop request ends a built-in command at its next wait. Control+C, the command
`stop` and the shutdown of the device send it. Only Control+C needs
`terminal-interrupt`. The shell drops the command and closes its files. A file
keeps the content that the command wrote before, so a stopped `cp` leaves an
incomplete copy. The shell does not start the next command of the line. It
waits for the programs, the pipeline stages and the background jobs that it
started. Control+C sends the request to the foreground command or pipeline, and
the shutdown sends it to each task. Each program must check its own signals.

The graphical Terminal has a Stop button for this. Enable `terminal-interrupt`
of `xila-terminal` and of the shell. The button appears when the shell first
runs a command. It is disabled when no command runs and in raw mode.

Limits:

- While a command runs in canonical mode and the input queue is full, the
  console waits up to 200 ms for each packet, or each host line on Unix. Then
  it drops the data. A command that pauses longer loses input, for example a
  paste into `cat > file` during a long flash write.
- A large paste into a command that does not read delays the interrupt.
- `stop SHELL` sends the request only to the task of the shell. The shell ends
  after its program, pipeline stages and background jobs end. To end them, stop
  each of their tasks.
- A process that a program starts itself, native or WebAssembly, does not
  receive the interrupt.
- The Wi-Fi controller completes each operation that it accepted. A stopped
  `wifi connect` can still join the network and save it. After a stopped
  `wifi scan`, a new scan or connection fails until the scan ends.
