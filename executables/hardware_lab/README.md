# Hardware Lab

Hardware Lab inspects, configures and drives the GPIO lines that the system
mounts under `/devices/gpio`. This is phase 1 of
[applications#17](https://github.com/xila-project/applications/issues/17):
the GPIO Lab.

The application uses only file operations and the control commands of Core's
`device::gpio` contract (`CONFIGURE`, `RELEASE` and `GET_CAPABILITIES`)
through the `fd_control` import. It has no board pin map and no target-specific
code. The same binary runs on a board, on the native runtime and in the
browser. On the native and browser targets, the Platforms virtual GPIO driver
supplies the lines.

## Use

1. Select a line in the list. The application opens the line read only, reads
   its capabilities and closes it again. This does not change the line.
2. Select the mode, the pull resistor and, for an output, the output stage.
   The lists show only the options that the line reports.
3. Select **Apply**. For an output, select **Apply** a second time: the first
   selection only asks for confirmation, because driving a pin can damage the
   circuit that is connected to it. Any other action cancels the confirmation.
4. For an output, **Toggle** inverts the level. **Blink** inverts it every
   500 ms until you select **Stop**, **Toggle**, **Apply**, **Release** or
   another line.
5. **Release** returns the line to high impedance and closes it. If the release
   fails, the application keeps the line, so that you can try again.

The status line names the cause of a failure: another program has the node
open (an opening is exclusive), the permissions refuse the access, the
controller refuses the option, or the node is gone. If the controller refuses a
new configuration of a configured line, the line is released.

The level line shows the input level, read every 250 ms, or the output level.

A line keeps its configuration after its descriptor closes, so the application
stops the blink and sends `RELEASE` for every configured line when its window
closes or its event loop stops with an error. A guest panic (`mise run
build:applications` builds with `-Cpanic=immediate-abort`) or a stop of the
application by another program leaves the lines configured until
xila-project/core#1254 is fixed.

## Line list

Without arguments, the guest opens the GPIO Lab window. `hardware_lab --list`
prints one line per node of `/devices/gpio` instead, in board order (`pin2`
before `pin10`): the node name, then the capabilities that the line reports
(`input`, `output`, `pull_up`, `pull_down`, `open_drain`). If the line cannot be
read, the name is followed by `busy` (another program has the node open: an
opening is exclusive), `permission_denied`, `missing` or `error <number>`.

```text
pin0 input output pull_up pull_down open_drain
pin3 input
```

## Limitations

- No edge events: the GPIO contract has no event or `poll` support yet
  (xila-project/core#384).
- No UART, I2C or SPI tools: no board that runs WebAssembly applications mounts
  these device nodes yet (xila-project/platforms#514,
  xila-project/platforms#515).

## Build and test

```sh
cargo test --locked -p xila-hardware-lab
cargo clippy --locked --target wasm32-wasip1 -p xila-hardware-lab -- -D warnings
```

The library holds the device-independent logic: the choices that a line offers
from its capabilities, the order of the names, the meaning of the error numbers
and the blink schedule. Its unit tests run on the host.

The signed package identifier is `dev.xila.hardware-lab`. For a development
launch, put the guest at `/applications/executables/hardware_lab` and run:

```sh
/applications/executables/wasm --developer-mode /applications/executables/hardware_lab
```
