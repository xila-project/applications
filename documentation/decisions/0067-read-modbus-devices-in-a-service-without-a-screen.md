# 0067. Read Modbus devices in a service without a screen

- Status: Proposed. Decision [0081](0081-confirm-the-values-of-the-mqtt-services.md) adds the confirmation of the values.
- Date: 2026-12-24
- Source: Recorded ([Issue 635](https://github.com/xila-project/applications/issues/635))
- Crates: xila-modbus-mqtt
- Review trigger: an RS-485 driver exists ([Platforms #11](https://github.com/xila-project/platforms/issues/11)), guests can set the last will of the MQTT device, or a program must write to a Modbus device

## Context

Energy meters, heating systems and inverters give their values over Modbus. Home Assistant and other systems read values from MQTT. Issue 635 decided the scope: a service without a screen, Modbus TCP first, no writes, and the discovery messages of Home Assistant.

## Decision

- The service is a WebAssembly program in its own package. It uses the guest modules `wasm::tcp` (decision 0066) and `wasm::mqtt` (decision 0065), so the host needs no new code.
- The crate `rmodbus` makes the requests and checks the answers. It is `no_std`, has the license Apache-2.0 and has functions for a client. The service calls only its four functions that read.
- The service corrects two gaps of `rmodbus` 0.13.0. The crate does not compare the number of bytes with the request, and it has the wrong numbers for the two exceptions of a gateway, so it reports the codes 10 and 11 as unknown.
- The configuration is one JSON file. The service checks the complete file before it connects. A message names the wrong entry. An unknown key is an error, because it can be a wrong spelling of an optional one.
- One request reads neighbouring registers. It never reads an address that the configuration does not name, because a device can refuse the complete request for one such address. After such a refusal, the service reads these registers one at a time.
- One task reads the devices one after the other. A connection and an answer have a limit of 3 seconds. A device ends its turn after 1 second, and continues with the register that waits longest. After a failure, the delay before the next attempt doubles from 1 second to 60 seconds.
- A value goes out when it changes, and at the latest after the longest period. The broker does not retain it, so a subscriber never gets an old value as a new one. The availability and the discovery messages are retained.
- After a failed read, the service publishes `None` as the value. Home Assistant then shows an unknown state, not the last value.
- The guest module `wasm::mqtt` cannot set the last will of the MQTT device. The discovery message therefore has an expiry time of two times the longest period.
- The unique identifier in Home Assistant comes from the topic prefix and the names. A name has no `-`, which joins them, so two registers cannot get the same identifier.
- The package tools accept a package with services and without a shortcut. The list `SERVICES` holds such packages. Continuous integration builds, signs with a throwaway key and verifies them. No release publishes them.

## Impact on the design priorities

- Flash memory: zero in the firmware. The released module has 104,480 bytes (2026-12-24). `rmodbus` adds 437 bytes to the module, compared with hand-written frames.
- RAM: 68 KiB of guest memory at most, with a stack of 16 KiB. The limits are 8 devices and 32 registers, and 64 bytes for a host or an address. In the released module, one device with 8 registers needs 42,807 bytes, and the longest accepted file needs 56,547 bytes (2026-12-24). The same files need 53,345 and 67,086 bytes in a build with panic messages. A test runs the longest file. 8 devices that answer at the same time are not measured. One connection stays open for each device.
- CPU time: one wake-up each second for the MQTT events, and 100 each second while the service waits for an answer.
- Security and stability: each length in an answer is checked before its use. The service cannot write to a device. It runs as the user of its package ([Core decision 0410](https://github.com/xila-project/core/blob/main/documentation/decisions/0410-run-each-packaged-service-as-its-own-user.md)). Its service file has the network right `connect`, which the TCP client needs.
- Maintainability: the protocol code comes from `rmodbus`. The service adds the configuration, the groups and the sessions.

## Alternatives that were rejected

- `modbus-core` 0.2.0. Its decoder of an answer reaches `unreachable!()` for a malformed frame, so a device could stop the service.
- Own frames. They save 437 bytes, but RTU will need checksums and other frame limits, which the crate has.
- A native service. It would use flash memory on each board, and a defect could stop the firmware.
- One request for a range with gaps. It saves requests, but some devices refuse the range, and others give values without a meaning.
- One task for each device. A silent device would not delay the others, but each task needs a stack.
- Retained values. After a power cut, Home Assistant would show an old value without a sign.

## Consequences

- A silent device delays the others by 3 seconds for each attempt. A slow device delays them by at most its turn of 1 second and one request, which can take 3 seconds for a new connection and 3 seconds for the answer.
- The broker keeps `available` after the Xila device loses its power. A subscriber other than Home Assistant must look at the age of the values.
- A new configuration needs a restart of the service.
- The MQTT device ends the session after 12 seconds without an answer of the network ([0070](0070-share-the-common-part-of-the-mqtt-services.md)). When a value waits for its confirmation, the service ends it 30 seconds after the last result ([0081](0081-confirm-the-values-of-the-mqtt-services.md)).
- The service is not tested on a board. No board image has an installer with the Cargo feature `package-services` yet.

## References

- [Issue 635](https://github.com/xila-project/applications/issues/635)
- [Decision 0064](0064-install-package-services-on-approval.md)
- [Decision 0065](0065-share-the-mqtt-frames-between-guests-and-the-shell.md)
- [Decision 0066](0066-give-guests-a-tcp-client-with-a-deadline.md)
