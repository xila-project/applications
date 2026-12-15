# Hardware Lab

Hardware Lab inspects the GPIO lines that the system mounts under
`/devices/gpio`. It is the GPIO Lab of
[applications#17](https://github.com/xila-project/applications/issues/17).

The application uses only file operations and the control commands of Core's
`device::gpio` contract through the `fd_control` import. It has no board pin map
and no target-specific code, so the same binary runs on a board, on the native
runtime and in the browser.

## Line list

The guest prints one line per node of `/devices/gpio`, in board order (`pin2`
before `pin10`): the node name, then the capabilities that the line reports
(`input`, `output`, `pull_up`, `pull_down`, `open_drain`). If the line cannot be
read, the name is followed by `busy` (another program has the node open: an
opening is exclusive), `permission_denied`, `missing` or `error <number>`.

```text
pin0 input output pull_up pull_down open_drain
pin3 input
```

Reading the capabilities opens the node and closes it again. It does not change
the line.

## Build and test

```sh
cargo test --locked -p xila-hardware-lab
cargo clippy --locked --target wasm32-wasip1 -p xila-hardware-lab -- -D warnings
```

The library holds the device-independent logic: the choices that a line offers
from its capabilities, the order of the names and the meaning of the error
numbers. Its unit tests run on the host.
