# 0102. Wait for descriptors in `poll_oneoff`

- Status: Proposed
- Date: 2026-12-27
- Source: Recorded ([Applications issue 176](https://github.com/xila-project/applications/issues/176))
- Crates: xila-wasm
- Amends: [0044](0044-engine-neutral-wasi-host.md)
- Review trigger: the network devices or the terminal of Xila get a readiness probe, or a guest needs the number of bytes of a descriptor that is not a pipe

## Context

`poll_oneoff` accepted only clocks. A subscription for a descriptor returned `ENOTSUP`. A guest that must stop its wait at a deadline, or that waits for two devices, had to try again and sleep in a loop. Record 0059 removes this loop only for a guest that waits for one device without a deadline.

Core has a readiness probe for each open file (`SynchronousFile::readiness`) and one hub that wakes the waiting tasks when a source changes (`ReadinessWaiter`). The poll of the native programs uses both.

## Decision

1. `poll_oneoff` accepts `fd_read` and `fd_write` subscriptions, alone or together with clocks. The host registers the task in the hub, then checks each subscription. If none is ready, the task sleeps until a source changes, a deadline passes or the guest is stopped. Then it checks again. There is no periodic check on a device. A computer wakes each wait after 100 milliseconds to see a shutdown (record 0033).
2. One call has at most 64 subscriptions, as before. This is the two directions of each of the 32 descriptors of record 0093.
3. A subscription for a descriptor needs the right `POLL_FD_READWRITE`, the right of its direction and the access mode of its direction.
4. An error of one descriptor is an event with this error, and the call succeeds. This is the text of Preview 1, and `poll` of the C library maps the event to `POLLNVAL`, `POLLHUP` or `POLLERR`. The errors are `EBADF` for a closed descriptor or a wrong access mode, `ENOTCAPABLE` for a missing right, `EISDIR` for a directory, `EPIPE` for a pipe without a reader and `EIO` for a device in error.
5. A pipe without a writer gives an event with the flag `HANGUP`.
6. The event of a pipe has the number of bytes that wait. For all other descriptors the number is zero.
7. A device without a readiness probe is ready at once. This is the rule of the virtual file system, of the native poll and of POSIX. The guest then yields one time, so it cannot stop the other tasks when it repeats the call.
8. The request keeps descriptor numbers, not open files. The guest is suspended, so its table cannot change during the wait. Each check looks for the descriptor again.

## Impact on the design priorities

- RAM: no static data. A call allocates 24 bytes for each subscription (calculated for a 32-bit target), the same as before. A wait for a descriptor adds one entry to the hub of Core.
- Flash memory: 1,408 bytes more for the WebAssembly runner with WAMR: 246,376 bytes, before 244,968. Static RAM stays at 156 bytes. Measured with `tools/size_probe/measure.sh wasm` (`thumbv7em-none-eabihf`) at base `5efbab16` on 2026-12-27. The build with Wasmi was not measured.
- CPU time: a guest that waits for a pipe or for a device with a probe does not poll. Each change of any source wakes all the waits for descriptors, and each one checks its own subscriptions again.
- Security and stability: the checks of the guest addresses run before the wait and again before each write. The rights and the access mode are the same as those of `fd_read` and `fd_write`.
- Maintainability: both engines use the same function.

## Alternatives that were rejected

- `ENOTSUP` for a device without a probe. It is more exact, but `poll` of the C library then reports `POLLERR`, and a program stops although a read works.
- An error of the call for a closed descriptor. The guest cannot see which descriptor is closed, and the ready ones are lost.
- A duplicate of each open file for the wait. It uses more memory and can hide the end of a pipe.

## Consequences

- The TCP client, the MQTT client and the terminal have no probe. A blocking read of these devices waits correctly after the event. A guest that sets `NONBLOCK` must still sleep between its attempts, so the guest modules `wasm::tcp` and `wasm::mqtt` keep their intervals of 10 and 50 milliseconds.
- `CharacterDevice::readiness` in Core receives no context of the opening. The TCP client and the MQTT client have one connection for each opening, so they cannot give a probe before that interface changes ([Core #1644](https://github.com/xila-project/core/issues/1644)).
- On WAMR, `poll_oneoff` in the start function still traps, as for a clock.

## References

- [Issue 176](https://github.com/xila-project/applications/issues/176)
- [0059. Wait for devices in WASI descriptor calls](0059-wait-for-devices-in-wasi-descriptor-calls.md)
- [0066. Give guests a TCP client with a deadline](0066-give-guests-a-tcp-client-with-a-deadline.md)
- [0093. Limit the open descriptors of each guest](0093-limit-the-open-descriptors-of-each-guest.md)
