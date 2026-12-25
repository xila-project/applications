# Modbus TCP to MQTT

This package reads registers of Modbus TCP devices, for example energy meters
and heating systems. It publishes the values over MQTT. Home Assistant finds
them without more configuration. The package is a service: it has no screen and
no shortcut.

The service only reads. It has no function that writes to a Modbus device.

## Installation

No release contains this package yet. Build it from the source code. You need
this repository, [mise](https://mise.jdx.dev) and the command `xila-package` of
[package_manager](https://github.com/xila-project/package_manager). Run in the
root of the repository:

```sh
mise run build:applications
CI_APPLICATION=modbus_mqtt CI_WASM_DIRECTORY=target/wasm32-wasip1/release-wasm \
  CI_PACKAGE_STAGING=target/modbus-mqtt mise -E ci run ci:stage-package
xila-package key generate package.seed package.pub
xila-package bundle build target/modbus-mqtt target/modbus-mqtt-bundle --signing-key package.seed
xila-package bundle archive target/modbus-mqtt-bundle modbus-mqtt.xpk
```

Keep `package.seed` secret. Copy `modbus-mqtt.xpk` and `package.pub` to the
directory `/temporary` of the device. The command needs a path with a `/`,
because it reads a word without `/` as the name of a package. The service
starts at each boot without a login, so the administrator must approve it:

```sh
sudo package install /temporary/modbus-mqtt.xpk --public-key /temporary/package.pub --allow-services
```

Without `--allow-services`, the command changes nothing. It shows the program,
the network right `connect`, the home and the network clients of the service.
After the installation, open a shell as root with `sudo command_line_shell`, and
run `reboot`. The service starts, creates its configuration directory and ends,
because it has no configuration. Xila starts it 6 times, and it writes the same
message each time.

Only root and the user of the service can read this directory, because the file
can hold the password of the broker. Copy `configuration.json` to `/temporary`
on the device. Xila empties `/temporary` at each start, so copy the file after
the restart. Then open a shell as root again, and run:

```sh
cp /temporary/configuration.json /users/service.dev.xila.modbus-mqtt/applications/dev.xila.modbus-mqtt/configuration/configuration.json
rm /temporary/configuration.json
reboot
```

The user of the service can read the copy that `cp` makes. A file that you push
directly to this directory with the mode `0600` belongs to root, and the service
cannot read it.

## Configuration

```json
{
  "broker": {
    "host": "192.168.1.10",
    "user_name": "modbus",
    "password": "secret"
  },
  "topic_prefix": "modbus",
  "longest_period": 60,
  "devices": [
    {
      "name": "meter",
      "address": "192.168.1.50",
      "unit": 1,
      "registers": [
        { "name": "voltage", "label": "Voltage", "kind": "input", "address": 0, "type": "f32", "unit": "V", "period": 5 },
        { "name": "energy", "label": "Energy", "kind": "holding", "address": 40, "type": "u32", "word_order": "low_first", "scale": 0.001, "unit": "kWh" },
        { "name": "temperature", "kind": "holding", "address": 100, "type": "i16", "scale": 0.1, "offset": -40, "unit": "°C", "period": 30 },
        { "name": "pump", "label": "Pump", "kind": "coil", "address": 3 }
      ]
    }
  ]
}
```

| Entry | Default | Meaning |
|---|---|---|
| `broker.host` | required | The name or the address of the MQTT broker, at most 64 bytes. |
| `broker.port` | 1883, or 8883 with `secure` | |
| `broker.secure` | `false` | Use Transport Layer Security. |
| `broker.client_identifier` | the broker selects one | At most 64 bytes. Different for each client of the broker. |
| `broker.user_name`, `broker.password` | none | At most 128 bytes each. |
| `topic_prefix` | `modbus` | The first level of the topics. Use a different one on each Xila device. |
| `discovery` | `true` | Send the discovery messages of Home Assistant. |
| `longest_period` | 60 | The longest time between two publications of a value, in seconds. |
| `devices[].name` | required | A level of the topics. |
| `devices[].address` | required | The name or the address of the Modbus device, at most 64 bytes. |
| `devices[].port` | 502 | |
| `devices[].unit` | 1 | The unit identifier. A gateway uses it to select a device. |
| `registers[].name` | required | The last level of the topic. |
| `registers[].label` | the name | The name in Home Assistant. |
| `registers[].kind` | required | `holding`, `input`, `coil` or `discrete`. |
| `registers[].address` | required | From 0 to 65535, as in the request. Some manuals write address 0 as 40001 or 30001. |
| `registers[].type` | required for `holding` and `input` | `u16`, `i16`, `u32`, `i32` or `f32`. |
| `registers[].word_order` | `high_first` | For a 32-bit type: `high_first` or `low_first`. |
| `registers[].scale`, `registers[].offset` | 1 and 0 | The published value is the register × scale + offset. |
| `registers[].unit` | none | The unit of measurement. |
| `registers[].period` | 10 | The time between two reads, in seconds. |

Two devices, or two registers of one device, cannot have the same name, so two
entries never publish to the same topic. Two registers of one device cannot have
the same `kind`, `address` and `type`.

A name has letters, digits and `_`, and at most 32 characters. A `coil` and a
`discrete` have no type, scale, offset or unit.

The service checks the complete file before it connects, so a wrong file never
gives a wrong value. If an entry is wrong,
it writes one message that names the entry, and ends:

```text
modbus_mqtt: configuration.json: devices, device 1 (meter), registers, register 2 (energy), type: use one of u16, i16, u32, i32, f32
```

Xila starts the service again 5 times, with the same message. Correct the file,
then restart the device.

## Topics

| Topic | Payload | Retained |
|---|---|---|
| `modbus/meter/voltage` | `230.1`, at most 6 digits after the decimal point | no |
| `modbus/meter/pump` | `ON` or `OFF` | no |
| `modbus/meter/availability` | `available` or `unavailable` | yes |
| `homeassistant/sensor/modbus-meter/voltage/config` | the discovery message | yes |

The service publishes a value when it changes, and at the latest after
`longest_period`. The broker confirms each value (quality 1). When values wait
and the broker confirms none for 30 seconds, the session ends, and the next
session publishes all the values again. A broker that omits one confirmation,
but sends the later ones, breaks the MQTT rules. The service does not find this,
so a lost value can be missing until it changes or until `longest_period`.

The unique identifier in Home Assistant is `modbus-meter-voltage`. It comes from
the names only, so you can change a label, an address or a unit and keep the
entity.

The broker keeps the old discovery message when you remove or rename a register,
change its kind or the prefix, or set `discovery` to `false`. Home Assistant then
keeps an entity that stays unavailable. To remove the entity, send an empty
retained message to its discovery topic:

```sh
mqtt publish --retain 192.168.1.10 homeassistant/sensor/modbus-meter/voltage/config
```

If the broker needs more, add `--port`, `--user` and `--password-file`. The
command `mqtt` needs the Cargo feature `mqtt-command` of the shell.

## Errors

- **A device does not answer in 3 seconds, or its answer is not valid.** The
  service publishes `unavailable`, and `None` as each value of this device. It
  connects again after 1 second. The delay doubles after each failure, to 60
  seconds.
- **A device refuses a register.** The service writes one message and publishes
  `None` as the value of this register. Home Assistant shows an unknown state. It
  reads the other registers.
- **A value is not a finite number.** As for a refused register.
- **The broker does not answer, or closes the session.** The service connects
  again with the same delays. The delay starts again at 1 second only after a
  session of 60 seconds. It reads no device while it has no broker.
- **The network is lost.** The MQTT device of Xila ends the session when the
  network gives no answer for 90 seconds. It ends earlier, after 30 seconds, when
  a value waits for its confirmation or a command finds no room. Then the service
  connects again. Home Assistant shows
  the values as unavailable after two times the longest period.
- **The broker hangs, but the network answers.** The service ends the session
  when values wait and the broker confirms none for 30 seconds. Then it connects
  again.

A device can refuse a request with an exception:

| Message | What to check |
|---|---|
| `the device has no such address (exception 2)` | `kind` and `address`. Some manuals write address 0 as 40001 or 30001. |
| `the gateway has no path to the device (exception 10)` | `unit`, and the configuration of the gateway. |
| `the gateway does not reach the device (exception 11)` | `unit`, and the power and the cable of the device behind the gateway. |
| `the device refused the request (exception 1)` | The device does not have this `kind`. |
| `the device refused the request (exception 3)` | The device does not accept this group of addresses. |
| `the device refused the request (exception 4)` or `6` | The device has a fault, or is busy. |

The message `the broker refused the session` is about the user name, the password
and the client identifier. Other messages about the broker end with an error
number of Xila, for example `0x0402` when nothing listens on the port, and
`0x010a` when no answer arrives in time.

## Limits

- This package is not tested on a board, and not with a real Modbus device. The
  tests use a simulated device and a small broker on a computer.
- The firmware needs the Cargo features `services`, `mqtt` and
  `tcp_client_device`, and an installer with the feature `package-services`. No
  board image has all of them yet.
- Modbus TCP only. Modbus RTU waits for an RS-485 driver
  ([platforms#11](https://github.com/xila-project/platforms/issues/11)).
- No write to a Modbus device.
- At most 8 devices, and 32 registers for all devices together.
- The service reads the devices one after the other. A device that does not answer
  delays the others by 3 seconds for each attempt. A slow device ends its turn
  after 1 second, so it delays them by that time and one request.
- After a wrong answer, the service closes the connection and opens a new one.
  A device that does not close its side keeps the old connection in the memory
  of Xila for at most 15 seconds, about 2.5 KiB each.
- Each device keeps one connection open. It uses about 2.5 KiB of the memory of
  Xila, so 8 devices use about 20 KiB in addition to the memory of the service.
- Each device of the file has its own connection, also behind the same gateway.
  The gateway must accept that number of connections.
- Modbus TCP has no encryption and no password. Use it on a network that you
  trust.
- The service sets no last will, so the broker keeps `available` when the Xila
  device loses its power. Home Assistant uses the expiry time of the
  discovery message instead.
- The page with the values does not exist yet
  ([applications#635](https://github.com/xila-project/applications/issues/635)).
