# 0081. Confirm the values of the MQTT services

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Issue 730](https://github.com/xila-project/applications/issues/730))
- Crates: xila-mqtt-frames, xila-mqtt-service, xila-modbus-mqtt, xila-wasm, xila-command-line-shell
- Review trigger: a service must keep values that the next session does not publish again, or a service sleeps between its sessions

## Context

The MQTT device of Core returns an event for each command that has an identifier ([Core decision 0423](https://github.com/xila-project/core/blob/main/documentation/decisions/0423-give-a-result-for-each-mqtt-command.md)). Without results, a service could not know whether the broker has a value, and `mqtt publish` succeeded before the acknowledgement. A broker that hangs while its computer still answers was not found when a service published often.

## Decision

- The services publish each value with quality 1, and each value has a result.
- The retained messages (discovery and availability) go out with quality 0 and have no result. The MQTT client of Core keeps the size of the connect packet free in its transmit buffer of 1 KiB, and only the rest can hold a message that waits for its confirmation. The longest discovery message does not fit there when the credentials are long. MQTT keeps the order of the messages in one connection, so the confirmation of a later value shows that the broker has the retained messages before it. Each service publishes a value after them.
- A value counts as published only while its session lasts. The guest client counts the commands that wait. When some wait and no result arrives for 30 seconds, the session fails. Each new session publishes all the last values again. So a value without a confirmation is always sent again.
- All values have the same identifier. The device permits it, and the service needs to know only that no result is missing.
- `Session::subscribe` waits until the broker accepts the filter. A refusal gives a message about the subscription and the rights of the user.
- `Client::finish` waits for the results before it ends the session.
- `mqtt publish` waits for the result before it ends the session. It accepts quality 2, because a clean session has no old packet identifiers. `mqtt subscribe` has its own error for a refused filter.

## Impact on the design priorities

- Flash memory: 48 bytes less for the shell with `mqtt-command` (size probe, `thumbv7em-none-eabihf`, 2026-12-25: 235,146 bytes before, 235,098 after). The released module of the Modbus service has 298 bytes more (105,379 before, 105,677 after). The firmware without `mqtt-command` does not change.
- RAM: no static RAM. The guest client has 24 bytes more (calculated). A message that waits for its confirmation uses the present transmit buffer of the device.
- CPU time: one more packet and one more event for each value. A program that waits reads the clock 20 to 100 times each second.
- Security and stability: a broker that takes values and does not confirm them no longer looks like a good one.
- Maintainability: the count and the time limit are in the guest client, so the two services share them.

## Alternatives that were rejected

- A confirmation state for each value. After a lost session, a service could send only the values without a result. But the broker does not retain the values, and a broker that started again has none of them. The service must send all of them in any case. The state costs memory for each value and changes nothing that a subscriber can see.
- Quality 0 with an identifier. The result then tells only that the client sent the value.
- Quality 0 for the periodic values, and quality 1 for the others. It saves one packet for each value, but it does not find a broker that hangs.
- Quality 2. It needs four packets for each value. A value that arrives two times does no harm.

## Consequences

- A broker can get a value two times, in two sessions.
- A broker that needs more than 30 seconds for each confirmation gets a new session each time.
- The device holds one result. While a service reads another device, it takes no events, and the next values wait. With a slow broker, a value of the Modbus service can thus wait about 6 seconds behind a device that does not answer: 3 seconds for the connection and 3 seconds for the answer.
- At most eight values wait for their confirmation. A slow connection to the broker thus limits the number of values for each second.
- A broker with MQTT 3.1.1 cannot refuse a publication. It closes the session or confirms a value that it drops.

## References

- [Issue 730](https://github.com/xila-project/applications/issues/730)
- [Decision 0065](0065-share-the-mqtt-frames-between-guests-and-the-shell.md)
- [Decision 0067](0067-read-modbus-devices-in-a-service-without-a-screen.md)
- [Decision 0070](0070-share-the-common-part-of-the-mqtt-services.md)
