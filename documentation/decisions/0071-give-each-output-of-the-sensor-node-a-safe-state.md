# 0071. Give each output of the Sensor Node a safe state

- Status: Proposed
- Date: 2026-12-24
- Source: Recorded ([Issue 672](https://github.com/xila-project/applications/issues/672))
- Crates: xila-sensor-node
- Review trigger: guests can read an analog input on a board with Wi-Fi ([Platforms #339](https://github.com/xila-project/platforms/issues/339)), or the MQTT device supports a last will ([Core #1435](https://github.com/xila-project/core/issues/1435))

## Context

The Sensor Node connects digital inputs, digital outputs and DS18B20 temperature sensors to Home Assistant. An output can switch a relay or a heater. The network, the broker or the service can fail while the output is on.

## Decision

- An output changes only after a command, or to a state that the configuration gives.
- `start` is the state from the start of the service to the first command. The default is `off`. The line has this level from the moment that the service drives it.
- `without_broker` is the state after the connection to the broker is lost: `keep`, `off` or `on`. The default is `keep`, because a short failure of the network must not switch a light.
- The service opens all lines and checks what they can do before it configures one. A wrong file moves no output, and also no line that is absent, in use or without the function. A driver can still refuse a line when the service configures it. The service ends, but the outputs before this one in the file had the state `start` for a moment. The supervisor starts the service again 5 times, so this can happen 6 times.
- The service ignores a retained command. The broker sends it at each connection, and it can be old.
- After a crash, Core releases the line (Core decision 0378). The supervisor starts the service again, and the output gets the state `start`. After 5 failed starts, the line stays released. The external circuit gives the level then.
- An update changes nothing until the device restarts. A restart, also after an update, releases the line, and the output gets the state `start`. The last command is lost, also with `keep`. The README tells the user what to do when this is dangerous.
- An old value never stays as a present one. When an input or a sensor fails, the service publishes `None` at once, and measures a sensor again after at most 10 seconds. As the second protection, a value expires in Home Assistant 15 seconds after the next one was expected.
- Each sensor has one entry. The configuration refuses the same address two times, and an entry without an address beside another entry on the same bus. Such an entry could take the sensor of the other one after a failure, and show the temperature of a wrong place.
- One task samples the lines every 50 milliseconds. It does not use the edge events of the GPIO device.
- The service has its own code for the DS18B20. The crates on crates.io drive the bus with a GPIO pin, but a guest uses the one-wire device. The crate `one-wire-bus` gives the checksum.
- The first version has no analog input. The boards with Wi-Fi reserve the analog converter for the entropy source.

## Impact on the design priorities

- Flash memory: zero in the firmware. The released module has 101,422 bytes and the package with a hybrid signature 114,688 bytes (2026-12-25).
- RAM: 64 KiB of guest memory at most, with a stack of 16 KiB. The limits are 8 inputs, 8 outputs and 8 temperature sensors. A test runs all 24 entries with the longest names, labels and classes, in a build with panic messages.
- CPU time: 20 wake-ups each second with a line, one without a line.
- Security and stability: the service runs as the user of its package, which is not root ([Core decision 0410](https://github.com/xila-project/core/blob/main/documentation/decisions/0410-run-each-packaged-service-as-its-own-user.md)). Each user can open the lines, the buses and the MQTT client of the device. The service opens only the lines and the buses that the configuration names. Each client that can publish to the broker can switch the outputs.
- Maintainability: the MQTT part comes from the shared library (decision 0070).

## Alternatives that were rejected

- The last state in a file, to restore it after a restart. An output could switch on after a power cut without a command.
- An `expire_after` alone, without `None`. Home Assistant would show the old value of a freezer for the complete period, which can be one day.
- `off` as the default of `without_broker`. Each restart of the access point would switch all lights off.
- Edge events. They find shorter pulses, but the service needs a wait for a line and for the network at the same time. A guest cannot wait for both.
- One package for each kind of sensor. Each one needs its own session, stack and guest memory.

## Consequences

- After each update, restart and crash, an output goes to `start`.
- The service can miss a pulse that is shorter than about 100 milliseconds with the default delay of a contact, and about 50 milliseconds without a delay.
- An output needs an external resistor for a defined level during the start and after a crash.
- Home Assistant has no expiry for a switch. After a power cut of the device, it shows the last state of an output.
- The service is not tested on a board.

## References

- [Issue 672](https://github.com/xila-project/applications/issues/672)
- [Decision 0064](0064-install-package-services-on-approval.md)
- [Decision 0070](0070-share-the-common-part-of-the-mqtt-services.md)
