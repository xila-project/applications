# Size probe

The probe links the entry point of one executable for
`thumbv7em-none-eabihf`, with the optimization settings of the Platforms
`release-embedded` profile. It excludes the board and its drivers. The binary
is only measured, never run.

The probe installs a console logger, as a firmware does. Without a logger, the
linker removes each log call and its message. The sizes thus include the log
calls and messages that the probe reaches. They do not include the console
driver of a board. Sizes from a probe without the logger do not compare with
these.

```sh
rustup target add thumbv7em-none-eabihf
mise run size:probe graphical_shell
mise run size:probe graphical_shell,graphical_shell/application-failures
mise run size:probe installer   # the `package` command
mise run size:probe installer_services  # with the services of packages
mise run size:probe installer_python    # with Python packages
mise run size:probe installer_fleet     # with the list of a fleet
mise run size:probe installer_fleet_report  # with the report to the owner too
mise run size:probe python              # the `python` command
mise run size:probe python_application  # the same, with the start of installed programs
mise run size:probe shell       # the shell without its default features
mise run size:probe shell_full  # the shell with its default features
mise run size:probe settings    # the `settings` command
mise run size:probe shell,shell/file-utilities
mise run size:probe shell,shell/gpio-command
mise run size:probe shell,shell/process-control
mise run size:probe shell,shell/account-commands
mise run size:probe shell,shell/mqtt-command
mise run size:probe activity
mise run size:probe activity,activity/process-control
mise run size:probe transfer    # the `transfer` command
mise run size:probe transfer,transfer/terminal-interrupt
mise run size:probe transfer,graphics  # the same, in a firmware with graphics
# the command and the shell that starts it at a login prompt
mise run size:probe shell,transfer,shell/console-management
mise run size:probe transfer_debugging # with console debugging and graphics
mise run size:probe wasm        # the WebAssembly runner with WAMR
mise run size:probe wasm,graphics      # the same, with the graphics import
```

The cost of console debugging is the difference between `transfer_debugging`
and `transfer,graphics`.

The probe needs `clang`, to compile the C code, and `llvm-size`. The feature
`wasm` also needs CMake. The probe uses the dependency versions of the
`Cargo.lock` of the repository. It reports `.text`, `.rodata`, `.data` and
`.bss` in bytes.

To compare a change, run the probe on the base revision and on the change, on
the same machine. The figures do not compare with those of other probes, for
example those in decision records 0043 and 0048.

## Heap

`mise run size:heap` measures the peak heap of one installation on the host.
The fixture is a signed native archive of 128 files, installed from a local
path, that a signed test registry authenticates. It reports:

- the installation peak, from the entry of the command to its return;
- the activation peak, from the start of the activation to that return.

Both count the heap above the heap in use at the entry of the command. The
host has 64-bit pointers, so the figures are larger than on a device. Use them
to compare revisions.
