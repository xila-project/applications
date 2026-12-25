# 0066. Give guests a TCP client with a deadline

- Status: Proposed
- Date: 2026-12-24
- Source: Recorded ([Issue 635](https://github.com/xila-project/applications/issues/635))
- Crates: xila-wasm
- Review trigger: the host supports descriptor subscriptions in `poll_oneoff`, or the device of Core gets Transport Layer Security

## Context

Core has a TCP client behind the device `/devices/network/tcp_client` (Core decision 0399). A guest opens the node, sends the control command `CONNECT` and then reads and writes the bytes. Modbus TCP is the first protocol that needs it. A guest has one task, so a server that stays silent must not block it.

## Decision

- The Cargo feature `tcp` of `xila-wasm` adds the guest module `wasm::tcp` with the type `Client`. It implements `Read` and `Write` of the standard library, so `read_exact` and `write_all` work.
- `Client::connect` waits. The host suspends the guest during the control command (decision 0059), and the device applies the time limit.
- After the connection, the descriptor is in non-blocking mode. A read or a write asks the device again every 10 ms until a deadline.
- The limit is a point in time, not a time for each call. A server that sends one byte at a time cannot extend it.
- During `connect`, the client changes the error `ConnectionReset` of the device to `ConnectionRefused`, because no connection was open.
- The function that sets the `NONBLOCK` flag moves to a module that the MQTT client and the TCP client share.

## Impact on the design priorities

- Flash memory: the host runtime needs no new import and no new code. The client is in the module of a guest that uses it. The device of Core is necessary, and it adds 13,028 bytes to the firmware (Core decision 0399).
- RAM: the client holds a descriptor and a time. The connection uses about 2.5 KiB in Core. After the drop, Core keeps this memory until the server closes its side, for at most 15 seconds. Core does not limit the number of connections, so a guest must wait before it connects again.
- CPU time: 100 attempts each second while the guest waits for an answer. None while it connects.
- Security and stability: the device decides which user can connect. The guest API adds no right. A WebAssembly service can open the device only if a service of its package has the network right `connect` ([Core decision 0410](https://github.com/xila-project/core/blob/main/documentation/decisions/0410-run-each-packaged-service-as-its-own-user.md)).
- Maintainability: about 160 lines, without a protocol.

## Alternatives that were rejected

- Blocking reads. The host suspends the guest without a limit, and one silent server stops the program.
- A time limit for each read, as in `std::net::TcpStream`. `read_exact` starts the limit again for each part of the answer.
- Functions that return `WouldBlock` to the program. Each protocol would write the same loop.
- WASI sockets. Both engines would need a larger interface (Core decision 0399).

## Consequences

- A guest that serves several connections at the same time sets a deadline in the past. Each call then tries one time.
- The board must mount the device, and the user of the guest must be its owner or in its group.

## References

- [Issue 635](https://github.com/xila-project/applications/issues/635)
- [Core decision 0399](https://github.com/xila-project/core/blob/main/documentation/decisions/0399-add-a-tcp-client-device.md)
- [Decision 0059](0059-wait-for-devices-in-wasi-descriptor-calls.md)
- [Issue 693](https://github.com/xila-project/applications/issues/693), the message of the installer about network rights
