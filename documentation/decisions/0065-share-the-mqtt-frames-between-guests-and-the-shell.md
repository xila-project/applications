# 0065. Share the MQTT frames between the guest API and the shell

- Status: Proposed. The refusal of quality 2 and the missing results are superseded by [0081](0081-confirm-the-values-of-the-mqtt-services.md).
- Date: 2026-12-24
- Source: Recorded ([Issue 525](https://github.com/xila-project/applications/issues/525))
- Crates: xila-mqtt-frames, xila-wasm, xila-command-line-shell
- Review trigger: the host supports descriptor subscriptions in `poll_oneoff`

## Context

Core has an MQTT client behind the device `/devices/network/mqtt_client` (Core decision 0375). An application writes command frames and reads event frames. A guest has no sockets, so each guest would write its own encoder and decoder. The shell needs the same code for a command.

The device holds one command and one event. While an event waits for its reader, the session takes no commands. A blocking write can then wait for ever in a program with one task.

## Decision

- The crate `libraries/mqtt_frames` encodes the commands and decodes the events. It does no input or output, and it takes the numbers from `device::mqtt`. The guest API and the shell use it.
- The Cargo feature `mqtt` of `xila-wasm` adds the guest module `wasm::mqtt` with the type `Client`. Its descriptor is in non-blocking mode for each command. A command waits for room only while no event waits. When an event arrives first, the command fails with `WouldBlock` and has no effect.
- The client gives three ways to read an event: without a wait, with a wait, and with a time limit. The wait without a limit clears the `NONBLOCK` flag during the read, so that the host suspends the guest (decision 0059).
- The client gives all events, not only the messages. A program must see that the session ended.
- The Cargo feature `mqtt-command` of the shell adds `mqtt publish` and `mqtt subscribe`. It is off by default, because no board mounts the device yet.
- `mqtt publish` refuses quality 2. The device ends a session without a wait for the handshake, and it gives no event when the handshake is complete. A broker can then drop the message, although the command succeeds. A session that stays open for a fixed time only hides the problem.
- The shell command reads the password from a file. It has no option for the password itself.

## Impact on the design priorities

- Flash memory: 9,628 bytes more for the shell with `mqtt-command` (size probe, `thumbv7em-none-eabihf`, 2026-12-24). Zero with the feature off. The guest client is in the module of a guest that uses it, not in the firmware.
- RAM: no static RAM. The reader holds one event, at most 1 KiB with the default buffers of the device.
- CPU time: a guest that only waits for messages does not poll. The wait with a time limit polls 20 times each second. A command that waits for room polls 100 times each second.
- Security and stability: the decoder checks each length. A guest with one task cannot block itself.
- Maintainability: one codec for the guests and the shell. The layouts stay in Core.

## Alternatives that were rejected

- Only the shell command. Each guest would write the same codec.
- The codec inside `xila-wasm`. The shell would then depend on the guest API.
- Blocking writes in the client. A guest with one task can wait for ever. A write that waits also moves at most 256 bytes (decision 0059), and the device refuses a part of a frame.
- A queue of events in the client, so that a command can always wait. The queue needs a limit, and the program must handle the full queue in the same way.
- A function `next_message` that hides the other events. The end of the session would look like a silent broker.

## Consequences

- A program must handle `WouldBlock` for each command that it sends while messages can arrive. It reads the event, which is ready, then sends the command again.
- A command has no result. A refused subscription ends the session.
- A program must read events also when it only publishes, so that the session sends its keep-alive packets.

## References

- [Issue 525](https://github.com/xila-project/applications/issues/525)
- [Core decision 0375](https://github.com/xila-project/core/blob/main/documentation/decisions/0375-add-an-mqtt-client-device.md)
- [Decision 0059](0059-wait-for-devices-in-wasi-descriptor-calls.md)
