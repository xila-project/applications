# 0070. Share the common part of the MQTT services

- Status: Accepted. The missing check for a broker that hangs is superseded by [0081](0081-confirm-the-values-of-the-mqtt-services.md).
- Date: 2026-12-24
- Source: Recorded ([Issue 672](https://github.com/xila-project/applications/issues/672))
- Crates: xila-mqtt-service, xila-modbus-mqtt, xila-sensor-node
- Review trigger: guests can set the last will of the MQTT device ([Core #1435](https://github.com/xila-project/core/issues/1435)), the device sends its keep-alive packet at a fixed interval ([Core #1465](https://github.com/xila-project/core/issues/1465)), or a service needs a session that this library does not support

## Context

The Modbus service (decision 0067) and the Sensor Node (decision 0071) publish values over MQTT without a screen. Both read a configuration file and name the wrong entry, describe the values to Home Assistant, and connect again after a failure. Without a shared library, a correction of one service does not reach the other one.

## Decision

- The crate `xila-mqtt-service` holds the common part: the readers of the configuration with the names of the entries, the entry `broker`, the topics, the discovery messages, the reasons of a failure, the delay before the next attempt and the loop of the sessions.
- Each service keeps what only it needs: its entries, its devices and the times of its measurements.
- The library is compiled into each guest. The firmware does not change.
- Each service gives the keep-alive time of its session. The MQTT device ends a session when the network gives no answer for 1.5 times this time ([Core #1463](https://github.com/xila-project/core/pull/1463)).
- The Sensor Node uses 8 seconds. So it finds a lost network after about 12 seconds, also while a publication waits, and its outputs change to their state without a broker.
- The Modbus service uses 60 seconds, so it finds a lost network after 90 seconds, or after 30 seconds when a value waits for its confirmation. Each silent Modbus device blocks its loop for 3 seconds. The MQTT device holds one event, and reads no answer of the broker while a second one waits. With 8 seconds, a few silent devices end a good session.
- The library has no check of its own for a broker that hangs while its computer still answers. The MQTT device sends its keep-alive packet only after half of the keep-alive time without a publication, or 5 seconds before its end if that is later. A service that publishes more often does not find this fault ([Core #1465](https://github.com/xila-project/core/issues/1465)). It needs a rare fault and a busy service at the same time.
- `None` is the payload of a value that the service cannot read. Home Assistant then shows the entity as unknown.
- The payloads of the availability are `online` and `offline`, the defaults of Home Assistant. The discovery message then needs no members for them.
- The Sensor Node and the Modbus service use the library.
- The payloads of the availability stay different: `online` and `offline` for the Sensor Node, `available` and `unavailable` for the Modbus service. A subscriber of the Modbus service thus sees no change. Its discovery messages name the two payloads.

## Impact on the design priorities

- Flash memory: zero in the firmware. Each package contains its own copy, so the library saves source code and no package bytes.
- RAM: one session. The library reads the configuration file through a buffer of 256 bytes.
- CPU time: for the Sensor Node, one keep-alive packet after 4 seconds without a publication, and one probe of the connection every 4 seconds when it is quiet. For the Modbus service, these times are 55 and 30 seconds.
- Security and stability: the names in topics have letters, digits and `_` only, so a configuration cannot make a different topic. The password goes into no message, and the `Debug` text of the entry `broker` shows the host only.
- Maintainability: one implementation of the parts that are difficult to test on a board.

## Alternatives that were rejected

- A copy in each service. Each correction must then be made two times.
- The common part in the host, behind a device node. It would use flash memory on each board, also without a service.
- One service with both functions. A package with Modbus code for a sensor node is larger, and a defect of one part stops the other one.
- A heartbeat topic that the service publishes and receives again. It also finds a broker that hangs. But it costs about 35,000 messages each day, and a broker that drops the topic because of its access rules ends a good session every 12 seconds.

## Consequences

- An entry cannot have the name `availability`.
- On a firmware without Core #1463, a service that publishes often does not find a lost network.

## References

- [Issue 672](https://github.com/xila-project/applications/issues/672)
- [Decision 0065](0065-share-the-mqtt-frames-between-guests-and-the-shell.md)
- [Decision 0067](0067-read-modbus-devices-in-a-service-without-a-screen.md)
