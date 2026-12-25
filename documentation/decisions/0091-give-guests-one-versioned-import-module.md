# 0091. Give guests one versioned import module and a list of control commands

- Status: Accepted
- Date: 2026-12-26
- Source: Recorded ([Applications issue 337](https://github.com/xila-project/applications/issues/337))
- Crates: xila-wasm
- Amends: [0007](0007-wasi-preview-1-confined.md), [0023](0023-task-metrics-as-fixed-size-records.md), [0046](0046-resume-wamr-imports-with-their-result.md), [0049](0049-serve-task-metrics-on-both-engines.md)
- Review trigger: the first release, a change of the signature of an import, or a guest that needs one more control command.

## Context

A package keeps its import names after its build. The Xila functions were in
three places: `fd_control` in `wasi_snapshot_preview1`, and the graphics and
task metrics functions in `host`, without a version. The `host` module also had
a `hello` function for tests. The graphics import of WAMR returned a retry
status, and each graphical guest had a loop for it. `fd_control` forwarded
each command, also power and firmware update commands, and only the device
permissions limited them. The task metrics call did not say which record layout
the guest reads.

## Decision

All Xila functions are in the import module `xila_v1`: `graphics_call`,
`task_metrics` and `fd_control`. Both engines serve them.
`wasi_snapshot_preview1` holds only WASI functions. `hello` is removed.

The number in the module name is the version of the import signatures. A new
function can join `xila_v1`. A change of the signature or of the meaning of a
function needs a new name or a new module.

The graphics import of WAMR uses the result replacement of record 0046. The
retry status is removed.

The first argument of `task_metrics` is the version of the records that the
guest reads. The host writes that layout, or returns status 5 and writes
nothing.

A later minor version can append fields to the graphics `AbiInformation`. A host
with a longer `AbiInformation` writes the part that fits the buffer of the guest,
from 16 bytes, and gives the full size in `required` and in `size`. It does not
return `BufferTooSmall` for a buffer of 16 bytes or more. The guest accepts the
larger size. Core states the same rule in its decision 0440
(https://github.com/xila-project/core/issues/1543).

`fd_control` accepts only the commands of a list. It refuses all others with
`ENOTSUP`, before it checks the rights and before the device gets the command.
The list holds the commands that the guests of this repository and the guest
library send:

| Device | Commands | Senders |
|---|---|---|
| Audio | `GET_CONFIGURATION`, `GET_WRITABLE`, `GET_VOLUME`, `SET_VOLUME`, `START`, `STOP` | Clock, Serpent, Synth |
| GPIO | `GET_CAPABILITIES`, `CONFIGURE`, `RELEASE` | Hardware Lab, Sensor Node |
| Human interface emulation | `GET_STATUS` | Shortcuts |
| Neural network | `LOAD`, `GET_INPUT_COUNT`, `GET_INPUT_INFO`, `SET_INPUT_INDEX`, `GET_OUTPUT_COUNT`, `GET_OUTPUT_INFO`, `SET_OUTPUT_INDEX`, `COMPUTE` | Digits, Story Writer |
| 1-Wire | `SEARCH`, `SELECT_ROM` | Sensor Node |
| TCP client | `CONNECT` | guest library |

## Impact on the design priorities

- RAM: none. The WAMR graphics state loses the stored call and its result.
- Flash memory: the list takes 84 bytes on a 32-bit target. The removal of
  `hello`, of the retry comparison and of the guest loop removes more code. Not
  measured.
- CPU time: a control command does a search of 21 entries. A graphics call that
  waits on WAMR enters the host one time, not two times.
- Security and stability: a new command of the system is not open to guests by
  default.
- Maintainability: a new guest command needs one line in the list and in this
  table.

## Alternatives that were rejected

- A list of refused commands: a new command is then open to guests.
- A list by device kind: it opens each command of the device, also a new one.
- A module for each function group: each module needs its own version.
- A version field in the task metrics header: the guest writes the header
  before the call, and the host must read guest memory for it.

## Consequences

Each guest that imports a Xila function needs a new build. Guests that send a
command of another device, such as UART, I2C, SPI, PWM, ADC, CAN or Bluetooth,
get `ENOTSUP`. WASI calls on those device files still work.
