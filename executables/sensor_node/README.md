# Sensor Node

This package connects digital inputs, digital outputs and DS18B20 temperature
sensors to an MQTT broker. Home Assistant finds each of them without more
configuration, and can switch the outputs. The package is a service: it has no
screen and no shortcut.

## Installation

No release contains this package yet. Build it, and sign it with your own key.
Keep `package.seed` secret, because it can sign other packages:

```sh
mise run build:applications
CI_APPLICATION=sensor_node CI_WASM_DIRECTORY=target/wasm32-wasip1/release-wasm \
  CI_PACKAGE_STAGING=target/sensor-node mise -E ci run ci:stage-package
xila-package key generate package.seed package.pub
xila-package bundle build target/sensor-node target/sensor-node-bundle --signing-key package.seed
xila-package bundle archive target/sensor-node-bundle sensor-node.xpk
```

Copy `sensor-node.xpk` and `package.pub` to `/temporary` on the device. Then
open a shell as root. The commands of the next sections need it:

```sh
sudo command_line_shell
```

The service starts at each boot without a login and can switch the outputs. So
the administrator must approve it with `--allow-services`. The path of the
package needs a `/`, because `package` searches a name without it in the
registry:

```sh
package install --allow-services --public-key /temporary/package.pub /temporary/sensor-node.xpk
reboot
```

At its first start, the service creates the directory of its configuration.
Then it ends, because it has no configuration. Only root and the user of the
service can read the directory. Copy `configuration.json` to `/temporary`, and
open the shell as root again. Xila empties `/temporary` at each start, so copy
the file after the restart:

```sh
cp /temporary/configuration.json /users/service.dev.xila.sensor-node/applications/dev.xila.sensor-node/configuration/configuration.json
rm /temporary/configuration.json
reboot
```

For an update, copy the new package and the key to `/temporary`. The old program
runs until the restart. The restart also moves the outputs, see
[Safe states](#safe-states):

```sh
package upgrade --public-key /temporary/package.pub /temporary/sensor-node.xpk
reboot
```

## Messages

The service writes its messages to the console of the board, which is the serial
port on most boards. Xila does not keep them. To see the messages of a start,
open the console before the start.

## Configuration

```json
{
  "broker": {
    "host": "192.168.1.10",
    "user_name": "garage",
    "password": "secret"
  },
  "name": "garage",
  "inputs": [
    { "name": "door", "label": "Garage door", "line": "pin4", "pull": "up", "class": "door" }
  ],
  "outputs": [
    { "name": "light", "label": "Garage light", "line": "pin5" },
    { "name": "heater", "label": "Heater", "line": "pin6", "without_broker": "off" }
  ],
  "temperatures": [
    { "name": "freezer", "label": "Freezer", "period": 60 }
  ]
}
```

The name of a line is the name of its node in `/devices/gpio`, for example `pin4`. The names
depend on the board.

| Entry | Default | Meaning |
|---|---|---|
| `broker.host` | required | The name or the address of the MQTT broker. |
| `broker.port` | 1883, or 8883 with `secure` | |
| `broker.secure` | `false` | Use Transport Layer Security. Without it, the user name and the password are readable on the network. |
| `broker.client_identifier` | the broker selects one | Different for each client of the broker. |
| `broker.user_name`, `broker.password` | none | |
| `name` | required | The name of the device in the topics and in Home Assistant. Different on each device. |
| `discovery` | `true` | Send the discovery messages of Home Assistant. |
| `longest_period` | 60 | The longest time between two publications of an input or an output, in seconds. |
| `name` of an entry | required | The last level of its topic. |
| `label` of an entry | the name | Its name in Home Assistant. |
| `line` | required | The GPIO line of an input or an output. |
| `inverted` | `false` | On is the low level of the line. |
| `inputs[].pull` | `none` | The pull resistor of the line: `none`, `up` or `down`. |
| `inputs[].debounce` | 50 | A new level counts after this time without a change, in milliseconds. 0 to 10000. |
| `inputs[].class` | none | The [device class](https://www.home-assistant.io/integrations/binary_sensor/#device-class) in Home Assistant, for example `door` or `motion`. |
| `outputs[].start` | `off` | The state from the start of the service to the first command: `off` or `on`. |
| `outputs[].without_broker` | `keep` | The state after the connection to the broker is lost: `keep`, `off` or `on`. |
| `temperatures[].bus` | `one_wire0` | The name of the node in `/devices/one_wire`. |
| `temperatures[].address` | the only sensor of the bus | The 16 digits of the address. They start with `28`. |
| `temperatures[].period` | 30 | The time between two measurements, in seconds. |

For the class `door`, `ON` means open. A contact that connects the line to ground
while the door is closed needs `"pull": "up"` and no `inverted`.

A name has letters, digits and `_`, and at most 32 characters. The name
`availability` is not available for an entry.
A host and a label have at most 64 bytes, and a user name and a password at most
128 bytes.

With several sensors on one bus, each entry needs an address. To find the
addresses, start the service with one entry without an address on this bus. The
message of the service lists all the addresses. The service refuses the same
sensor in two entries.

The service checks the complete file and all the lines before it changes a
line. If an entry is wrong, it writes one message that names the entry, and
ends:

```text
sensor_node: configuration.json: inputs, input 1 (door), pull: use one of none, up, down
```

Xila starts the service again 5 times, with the same message. Correct the file,
then restart the device.

## Topics

| Topic | Payload | Retained |
|---|---|---|
| `xila/garage/door` | `ON`, `OFF` or `None` | no |
| `xila/garage/light` | `ON` or `OFF` | no |
| `xila/garage/light/set` | the command `ON` or `OFF`, from Home Assistant | must not be |
| `xila/garage/freezer` | `-18.1`, in degrees Celsius, or `None` | no |
| `xila/garage/availability` | `online` | yes |
| `homeassistant/switch/xila-garage/light/config` | the discovery message | yes |

The service publishes an input or an output when it changes, and at the latest
after `longest_period`. It publishes each measurement of a sensor. After a
command, it publishes the state of the output.

The broker confirms each of these values (quality 1). A broker that omits one
confirmation, but sends the later ones, breaks the MQTT rules. The service does
not find this, so a lost value can be missing until the next publication.

An old value never stays as a present one:

- When the service cannot read an input or a sensor, it publishes `None` at once.
  Home Assistant shows the entity as unknown until the next good value.
- When the service or its network stops, Home Assistant shows an input as
  unavailable 15 seconds after `longest_period`, and a temperature 15 seconds
  after its `period`. Home Assistant has no such time for a switch.

The unique identifier in Home Assistant is `xila-garage-light`. It comes from
the names only, so you can change a label or a line and keep the entity. When
you remove or rename an entry, the broker keeps its discovery message. Remove it
with an empty message:

```sh
mqtt publish --retain 192.168.1.10 homeassistant/switch/xila-garage/light/config
```

## Safe states

An output changes only after a command, or to a state that the configuration
gives.

| Situation | State of an output |
|---|---|
| The device starts, before the service runs | The line is not driven. |
| The configuration is wrong, or a line does not exist or is in use | The service drives no line. |
| The service starts | `start`. The line has this level from the moment that the service drives it. |
| The broker does not answer yet | `start`. |
| The connection to the broker is lost | `without_broker`. With `keep`, the last state. |
| The broker returns | No change. The service publishes the state and waits for a command. |
| The broker sends a retained command | No change, because the command can be old. The service writes a message. |
| A command is not `ON` or `OFF` | No change. The service writes a message. |
| The package is updated | No change until the device restarts. |
| The device restarts, also after an update | The line is not driven, then `start`. The last command is lost. |
| The service crashes | The line is not driven, then `start` after 1 second or more. The last command is lost. |
| The service crashes 6 times without a run of 60 seconds | The line stays not driven until the device restarts. |

**After each update, restart and crash, an output goes to `start`, also when a
command gave it another state and with `without_broker` set to `keep`.** A lamp
that was on goes off. A heater with `start` set to `on` goes on, and nobody sent
a command.

If this is dangerous for an output:

- Set `start` to the state without danger.
- Connect the relay so that a line that is not driven gives the same state. Add a
  pull resistor that keeps the relay in this state. Without it, the state is not
  known during the start and after a crash.
- Install an update only when the output can change without danger.
- Add a protection that does not need this device, for example a thermostat with
  a limit in the circuit of a heater. If no state is without danger, do not
  connect the output to this device.

The service finds a closed connection immediately, and a lost network after about
12 seconds. The state `without_broker` applies then. While a publication waits
for the lost network, the service reads no input. After a short failure of the network, the broker can deliver a
command that is some seconds old.

Do not use an output for a function that protects people or equipment. The
service has no certification, and the timing depends on the network.

## Errors

- **A sensor does not answer, or its answer is damaged.** The service writes one
  message and publishes `None`. It tries again after `period`, and at the latest
  after 10 seconds.
- **A sensor gives 85 degrees.** This is the value of a DS18B20 before its first
  measurement, so the service reports a problem of the supply. It cannot
  publish a real temperature of exactly 85 degrees.
- **The broker does not answer or refuses the session.** The service writes the
  reason and connects again after 1 second. The delay doubles after each
  failure, to 60 seconds.

## Limits

- This package is not tested on a board, not with a real DS18B20 and not with
  Home Assistant. The tests use virtual lines, a simulated bus and a small
  broker on a computer.
- The firmware needs the Cargo features `services`, `mqtt` and `gpio`, and
  `one_wire` for the temperatures. Its installer needs the feature
  `package-services`. No board image has all of them yet.
- No analog input. The boards with Wi-Fi reserve the analog converter for the
  random numbers of secure connections
  ([platforms#339](https://github.com/xila-project/platforms/issues/339)).
- At most 8 inputs, 8 outputs and 8 temperature sensors.
- The service reads the inputs every 50 milliseconds. With the default
  `debounce`, it can miss a pulse that is shorter than about 100 milliseconds.
  With `debounce` set to 0, it can miss one that is shorter than about 50.
- A line can exist and still refuse its configuration, for example when a driver
  uses it. The service ends, but the outputs before this one in the file had the
  state `start` for a moment. Xila starts the service again 5 times, so this can
  happen 6 times.
- A DS18B20 needs its supply wire. The mode with two wires is not supported.
- The firmware must contain
  [core#1463](https://github.com/xila-project/core/pull/1463). On an older one,
  a service that publishes often does not find a lost network.
- A broker can hang while its computer still answers, or a proxy can answer in
  its place. The service finds this after about 9 seconds when it publishes
  nothing for 4 seconds, and after about 30 seconds in the other cases. The
  state `without_broker` applies then.
- The service sets no last will, because the guest library cannot set one. So the
  broker keeps `online` when the device loses its power. The inputs and the
  temperatures expire in Home Assistant. Home Assistant has no expiry for a
  switch, so an output keeps its last state there.
- Each client that can publish to the broker can switch the outputs. Use a
  broker with user names and access rules.
