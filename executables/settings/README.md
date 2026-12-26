# Settings

The Appearance tab changes the shared Shadcn theme for all open windows in the
current session. Changes apply immediately and are saved to
`<home>/.appearance`, in the current user's home.

On screens with brightness control, the Appearance tab also has a
**Brightness** slider, from 10 % to 100 %. The level applies while the slider
moves and is saved with the appearance when it is released (or after each
keypad step), so it is restored at start-up and login with the theme. The
slider never goes below 10 %, so the screen cannot go dark by accident; screens
without brightness control, such as the native and browser examples, hide it.

The default is **Zinc dark**, with automatic primary and secondary colors from
the shared theme's zinc palette. Selecting light mode also switches automatic
colors to zinc light. Blue, green, orange, rose and violet presets keep their
colors when switching modes; the theme chooses contrasting text automatically.

The graphical shell restores each user's appearance after login, before opening
the desktop. Native and browser startup also restore root's appearance for the
login screen. Other platforms can call `graphics::appearance::restore_appearance`
after mounting the filesystem or after login; the caller must not hold the LVGL
lock.

Both shells create the private home recorded in the user's account before
dropping login's privileges and set `HOME` for the session. New accounts record
`/users/<user name>`, accounts created before homes were recorded keep
`/users/<user id>`, and root uses `/users/root`. Renaming an account keeps its
recorded home. Home directories are owned by that user and their
primary group, with mode 0700; appearance records have mode 0600. Missing
preferences use the default. Invalid or unreadable preferences are logged and
leave the startup theme intact; Settings displays a warning and allows saving a
replacement.

Preferences use a bounded, versioned record with a checksum. Settings writes and
flushes a temporary file before replacing the saved file with a filesystem
rename. If saving fails, the selected appearance still applies for this session
and Settings displays an error. Reboot persistence requires a persistent backing
disk; an in-memory or newly formatted disk starts with the default appearance.

## High contrast

The `high-contrast` Cargo feature adds **High contrast** to the Appearance tab.
It is off by default and enables the
[high contrast palette](https://github.com/xila-project/core/blob/main/subsystems/graphics/README.md#high-contrast-palette)
of Core. The switch applies to the light mode and to the dark mode. While it is
on, the palette replaces the primary and secondary colors, so their controls are
disabled. The saved colors come back when the switch is off. A board must enable
this feature of Settings: the Core feature alone does not add the switch.

## On-screen keyboard layout

The `keyboard-azerty` and `keyboard-qwertz` features add **Keyboard layout** to
the Appearance tab. Each feature adds the layout in Core. The choice offers
**Automatic** and the layouts of the build. **Automatic** follows the language
of the build. A change applies at once and is saved with the appearance. A
build without these features has QWERTY only, so Settings shows no choice. A
board must enable the features of Settings: the Core features alone do not add
the choice.

## Password

The tab changes only the password of the user that runs Settings. Account
records are readable by root only, so a short-lived root task checks the
current password and then sets the new one. The check counts against the retry
limit of the logins. The root account has no password record
([decision 0057](../../documentation/decisions/0057-change-the-own-password-in-a-root-task.md)).

## Screen idle

The `screen_idle` feature adds **Dim screen after** and **Turn screen off after**
on screens with brightness control. Each timeout starts after the last input.
Both default to **Never**. If the screen turns off before the dim timeout,
it skips dimming. Input restores the selected brightness. The input that
wakes a dark screen is withheld from the application.

## Session lock

The `session-lock` feature adds **Lock when the screen turns off** below these
timeouts. Enable it with the feature of the same name of the
[graphical shell](../shell/graphical/README.md#session-lock), which locks the
session. The switch is off by default and applies to the present user. It has no
effect while **Turn screen off after** is **Never**. An account without a
password cannot turn it on.

The file `.session_lock` in the home directory of the user holds the choice. The
lock is on when the file exists, so an image can contain the file for an account.

## Network settings

The `network-settings` feature enables the Network tab. It is on by default.
Boards without network interfaces can build Settings with
`default-features = false` and select their time zone features separately.

Wi-Fi interfaces advertising station capabilities have a Wi-Fi tab in their
Network configuration panel. It supports radio control, bounded scan results,
security/signal/channel/BSSID metadata, ephemeral password entry, connect,
disconnect and progress/error status. Progress refreshes while the panel is open,
including when there is no user input. Passwords are masked and cleared after
submission or dismissal; Settings saves no network profiles or credentials.
Unsupported authentication methods are displayed but cannot be selected for
connection. See the native example's `--mock-wifi` mode for hardware-free testing.

Settings opens an interface for reading and writing. If the mode of its device
node does not let the user write, Settings opens it only to read. The panel then
shows the state of the interface and disables the controls that change it.

## Package upgrades

The `package-upgrade-count` Cargo feature adds **Upgrades** to the About tab. It
is off by default. Enable it in firmware that also has the `package` command.

Settings checks the repositories each time the user opens the tab. It runs the
checks of `package list --upgradable`: it reads signed metadata only, saves
nothing and downloads no archive. The line shows one of these values:

| Value | Meaning |
| --- | --- |
| Checking… | The check runs. |
| None | No installed package has an upgrade. |
| A number | The number of packages with an upgrade. |
| No network connection | A connection to a repository failed. |
| The check failed | Another problem occurred. `package list --upgradable` names it. |

The interface stays responsive during the check. The check stops when the user
leaves the tab or closes Settings. A number can be less than the real one when
the check of another package fails.

## Time zone

The General tab shows the current time zone and updates the local time once
per second while the tab is visible. Root can choose one editor at a time.
When root chooses another editor, Settings replaces the previous one.

- **Zone name**, only in builds with a `time-zone-names-*` feature: a region,
  then a zone of that region from the IANA tables that the build links.
  Saving stores both the IANA name and its POSIX TZ string. This is the
  default editor when it exists. When the stored name is not in the tables,
  no region is selected.
- **UTC offset**, with the `time-zone-offset-form` feature (default on): a
  lightweight form that builds the POSIX TZ string, so that nobody has to
  type one. It takes the standard offset (UTC-12:00 to UTC+14:00, in steps of
  15 minutes, written with the POSIX sign inversion and the numeric tzdata
  abbreviation, `<+01>-1`) and an optional daylight saving time of one hour
  with a rule preset: "European Union" (last Sunday of March to last Sunday
  of October at 01:00 UTC, written as the local times of the chosen offset)
  or "United States" (second Sunday of March to first Sunday of November at
  02:00 local time), for example `<+01>-1<+02>,M3.5.0,M10.5.0/3` for Paris.
  The form shows the generated string live and stores it without a name; its
  preset dropdown is built only when daylight saving time is first turned
  on. This is the default editor without a names feature.
- **TZ string (advanced)**: a raw POSIX TZ string, checked while it is typed.
  It also takes custom daylight saving rules, unusual shifts (30 minutes,
  two hours) and abbreviations (CET, CEST) that the offset form does not
  offer.

Core stores the setting in `/configuration/system/time_zone.json`. Settings
has no [graphical elevation prompt](https://github.com/xila-project/applications/issues/302).
Members of the `sudo` group can change the time zone in the Shell with
`sudo time_zone VALUE`, on boards that enable the `time-zone-command` feature
of the Shell.
Settings writes the file after it releases the graphics lock, then shows the
result. Settings reads the setting in use from
Core (`local_time::stored`), not from the file. Programs started after the
change use it at once through the `TZ` environment variable; the graphical
shell clock follows it at its next update; running WebAssembly applications
keep their value until they restart.

Cargo features select the zone names, one per IANA region of
`xila-time-zone`, which combine: `time-zone-names-africa`,
`time-zone-names-america`, `time-zone-names-antarctica`,
`time-zone-names-arctic`, `time-zone-names-asia`, `time-zone-names-atlantic`,
`time-zone-names-australia`, `time-zone-names-etc`, `time-zone-names-europe`,
`time-zone-names-indian`, `time-zone-names-pacific` and `time-zone-names-all`.
`time-zone-names-legacy-aliases` adds the legacy aliases (`US/Eastern`). The
default is no names. The flash cost of each region is in the `xila-time-zone`
README; with all regions, the 451 names cost about 11.7 KB on Cortex-M. The
selector keeps the regions as 2-byte name indexes (12 groups with all
regions) and LVGL holds the zone list of the selected region (at most 1,581
bytes, for the 144 names of America).

## First boot assistant

The optional `first-boot-assistant` Cargo feature adds `FirstBootAssistant`,
which the graphical shell opens at the login of an account in the `sudo` group
until the user closes it once. The first account is in that group. Enable the assistant
with the feature of the same name of `xila-graphical-shell`. The assistant
shows the Wi-Fi panel, when the device has a Wi-Fi station interface, then the
time zone section. It starts one network scan when the radio is on. **Skip**
leaves a step. The button reads **Next** when Wi-Fi is connected and **Finish**
when the time zone is saved.

When it closes, the assistant writes
`/configuration/applications/first_boot_assistant`. It does not open while
that file exists. If the device loses power before the assistant closes, or if
the write of the file fails, it opens again at the next such login. A factory
reset keeps the time zone. It removes the file, so the assistant opens
again after the creation of the first account.

## Factory reset

The optional `factory-reset` Cargo feature enables Core's `recovery` feature
and adds a Factory reset entry to the General tab when Settings runs as
root. Where Settings is installed in the sudo command directory, run
`sudo settings`. Open the entry and select **Erase and restart** to erase local
accounts, personal data, saved crash reports and Wi-Fi settings. The reset
keeps mounted file systems and installed applications. If the restart
request fails after the reset, restart the device manually.

Enable this feature only in firmware that never mounts a file system after
boot and supports restart. Use firmware recovery at boot on other boards.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0021. Make the Settings Network tab optional](../../documentation/decisions/0021-optional-settings-network-tab.md)
- [0026. Require root for package and time zone changes](../../documentation/decisions/0026-require-root-for-system-changes.md)
- [0032. Confirm factory reset in the shell and Settings](../../documentation/decisions/0032-confirm-factory-reset-in-applications.md)
- [0034. Release the graphics lock before an await that can suspend](../../documentation/decisions/0034-release-the-graphics-lock-before-a-suspension.md)
- [0052. Run a first boot assistant after the first account](../../documentation/decisions/0052-run-a-first-boot-assistant-after-the-first-account.md)
- [0072. Check for package upgrades in the Settings task](../../documentation/decisions/0072-check-for-upgrades-in-the-settings-task.md)

## Static address

The `static-address` feature adds the **IPv4** page to each network interface
that has a hardware address. It is off by default. The page has three fields:
the address with its prefix (`192.168.1.10/24`), the gateway and one DNS
server. The gateway and the DNS server are optional. The gateway must be in the
network of the address.

**Apply** and **Use DHCP** change the running system. They also save the values
for the next start when the firmware enables
`xila/network_persistent_configuration`, the user is root and the interface is
an Ethernet or a Wi-Fi interface. If not, the page says that a restart restores
the start configuration.

To leave a wrong address, press **Use DHCP**. A restart does not remove a saved
address. If Core refuses a value, the interface returns to DHCP and nothing is
saved. **Apply** can close open connections, because it removes the old address.

Do not enable the feature with the Espressif Wi-Fi driver before
[platforms#764](https://github.com/xila-project/platforms/issues/764) is
corrected. This driver also starts DHCP on an interface with a static address,
at the start and when the network or the access point changes. The old gateway
and DNS server stay, so the new network can be unusable. The page then shows
"Address from DHCP" above the static values. **Use DHCP** removes them.
