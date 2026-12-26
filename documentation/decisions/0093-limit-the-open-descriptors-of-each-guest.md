# 0093. Limit the open descriptors of each guest

- Status: Accepted
- Date: 2026-12-26
- Source: Recorded (https://github.com/xila-project/applications/issues/772)
- Crates: xila-wasm
- Review trigger: a guest that needs more descriptors, or a measurement of the memory of one open device

## Context

Each open descriptor holds host memory, and the linear memory limit of record
0029 does not include it. All descriptors are in one table: files, directories,
devices and, through their devices, network connections. These values are for a
32-bit target. An open TCP client holds about 2.5 KiB in Core (record 0066): a
receive buffer and a send buffer of 1024 bytes each, plus the socket state. An
idle MQTT session holds about 7.2 KiB ([Core decision 0375](https://github.com/xila-project/core/blob/main/documentation/decisions/0375-add-an-mqtt-client-device.md)).
A TLS session holds more. A neural network descriptor holds its model. The
memory of an ordinary open file is not measured.

The bundled guest that needs the most descriptors is `sensor_node`. It can hold
8 inputs and 8 outputs open, together with the standard streams, the preopened
directory, the broker connection and the files that it reads for a short time.
`modbus_mqtt` can hold 8 TCP devices and the broker connection.

## Decision

A guest has at most 32 open descriptors, the standard streams and the preopened
directories included. At the limit, `path_open` returns `EMFILE` before it
opens the path. The limit is one constant, `MAXIMUM_OPEN_DESCRIPTORS`.

## Impact on the design priorities

- RAM: 28 descriptors remain for a guest with the standard streams and one
  preopened directory. 28 TCP clients hold about 70 KiB, and 28 MQTT sessions
  hold about 200 KiB (both calculated). The limit bounds the number of
  descriptors, not their memory. The table reserves no memory for the limit, and
  the limit adds no static data and no allocation.
- Flash memory: one comparison.
- CPU time: one comparison for each open.
- Security and stability: a guest that never closes its files gets `EMFILE`
  early. It can still use much of the heap of a small board.
- Maintainability: one constant.

## Alternatives that were rejected

- 16 descriptors: too few for the largest configuration of `sensor_node`.
- A limit that the board gives to the runner, as in record 0029: no board needs
  another value today.
- A limit on TCP clients only: each other device also holds memory.

## Consequences

The limit applies to each guest. It does not limit the sum of all guests.
A guest that holds many hardware lines can reach the limit. A limit on the
memory of the open devices is not part of this decision.
