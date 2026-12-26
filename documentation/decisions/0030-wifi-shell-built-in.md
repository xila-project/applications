# 0030. Provide Wi-Fi commands in the command-line shell

- Status: Accepted
- Date: 2026-12-07
- Source: Recorded (https://github.com/xila-project/applications/issues/355)
- Crates: `xila-command-line-shell`
- Review trigger: The Wi-Fi device gains a command to forget a profile.

## Context

A board without a screen needs a way to set up Wi-Fi. Core exposes Wi-Fi
control commands through the virtual file system.

## Decision

Add a `wifi` built-in behind the `wifi-command` Cargo feature. Use the
device control commands to scan, connect and report status. Leave profile
writes to the driver. To forget a network, compare the field `ssid` of
the Espressif profile `/configuration/system/wifi.json` with the requested
name and remove the matching file.

Require root for connection changes and profile removal. Read passwords
from standard input after confirming that terminal echo is off.

## Impact on the design priorities

The built-in needs no package slot or additional executable. Disabling
the feature removes the command and its strings from the shell.

## Consequences

The Espressif driver can retain a removed profile in memory until the
next firmware restart. Other drivers can expose Wi-Fi controls without
implementing the Espressif profile format.
