# Modbus TCP to MQTT

This package reads registers of Modbus TCP devices, for example energy meters
and heating systems. It publishes the values over MQTT. Home Assistant finds
them without more configuration. The package is a service: it has no screen and
no shortcut.

The service only reads. It has no function that writes to a Modbus device.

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
`longest_period`. The unique identifier in Home Assistant is
`modbus-meter-voltage`. It comes from the names only, so you can change a label,
an address or a unit and keep the entity.

The broker keeps the old discovery message when you remove or rename a register,
change its kind or the prefix, or set `discovery` to `false`. Home Assistant then
keeps an entity that stays unavailable. To remove the entity, send an empty
retained message to its discovery topic:

```sh
mqtt publish --retain 192.168.1.10 homeassistant/sensor/modbus-meter/voltage/config
```

If the broker needs more, add `--port`, `--user` and `--password-file`. The
command `mqtt` needs the Cargo feature `mqtt-command` of the shell.
