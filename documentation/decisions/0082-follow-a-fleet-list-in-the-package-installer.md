# 0082. Follow a fleet list in the package installer

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded (https://github.com/xila-project/package_manager/issues/204)
- Crates: xila-package-application
- Review trigger: a device must enter a fleet without a computer, for example with a code on its screen, a second program must run a check at an interval, or a list must contain settings or a firmware version

## Context

The owner of several devices signs a list of exact packages for each group (package_manager decision 0033). A server that is separate from the registries gives this list ([workspace decision 0025](https://github.com/xila-project/workspace/blob/main/documentation/decisions/0025-fleet-source-outside-the-registry.md)). The device must read the list, install the difference and repeat this without a person.

## Decision

- The `package` command contains all the device code, behind the Cargo feature `fleet`. The feature is off by default.
- Three files in `/configuration/system/packages/` hold the state: `fleet.json`, `fleet.list` and the optional `fleet.credential`. Without `fleet.json`, the device is in no fleet.
- The device has no command to enter or leave a fleet. `xila-package fleet device` verifies the list on a computer and writes `fleet.json` and `fleet.list`. They come with the storage image, or root copies them to a device that runs. `fleet.json` is the last file to copy and the first one to remove. Root copies it under another name and then renames it, so a power cut leaves the device outside the fleet, and never with an incomplete file.
- The device verifies the saved `fleet.list` with the key of `fleet.json` before each download. If this key signed it for another fleet or group, the check stops with an error: root copied the files of two fleets.
- If `fleet.list` is missing, damaged or not readable, or if another key signed it, the device has no version limit. It writes a warning to the log, then accepts each correct list of the present key, also an old one, and saves it as the new limit. `status` gives an error until then. The device does not stop, because a power cut during a change of the key also leaves a list of the previous key.
- The credential is the value of one `Authorization` header. The device sends it only to the fleet source and refuses each redirect of this source. No message contains it.
- Applications owns the task that repeats the check. The task and `package fleet apply` run the same function with the same package lock and the same recovery. The firmware of a board only starts the task, as it starts the services of Core.
- The task calls the recovery of the installer one time at its start, before the first delay. A device without a person thus does not keep an interrupted update until the next command. The repair needs no fleet and no network. It corrects only an operation that did not finish: it does not find a file that is damaged later ([#783](https://github.com/xila-project/applications/issues/783)).
- A package of the list goes through the same path as `package install` and `package upgrade`. The list adds one comparison: the archive of the registry entry must be the one of the list. There is no second index or archive path. A higher version is an upgrade, so it keeps the approval of the services (decision 0064). Only a lower version is a downgrade, which needs the approval in `fleet.json`.
- A name in the `remove` part of the list removes the package from each source, also a package that a person installed. A package that the list does not name stays. The removals run only if no installation failed.
- After a failed connection to a registry, the check does not contact it again for the other packages. One connection can take 15 seconds, and the check holds the package lock.
- A check runs each 60 minutes, with a random addition of 0 to 10 percent. The first one runs after a random delay of 0 to 5 minutes. After a failed connection, or while another package command runs, the task tries again after 1, 2, 4 minutes and so on, up to the interval. There is no option for the interval.
- After 3 checks of one list version in which the device refused an archive after its download, the packages of this version wait for one day before each next download. The archive can be incorrect, its services can have no approval, or the file system can be full. The pause is for one key generation and one version.
- The device stores no progress and no result. A check without a change writes nothing. `status` compares the saved list with the installed packages.
- The device restarts after a change of a package with services only when `fleet.json` permits it. The need for a restart stays in RAM until the device restarts, also after a check that ended with an error or a `package fleet apply` of a person. A recovery that finished the change of a service also needs one restart, because the service did not start at the boot. The recovery itself records this need, so it does not depend on the command or the task that ran it, or on the interrupted operation: an installation, an upgrade, a rollback or a removal. A board that runs `package recover` before it starts the services then restarts one time without need. A recovery that failed does not count, because it can fail at each boot. The task requests the restart after each check.
- The task reconciles the code store only after a check that started to change a package, or after a recovery.

## Impact on the design priorities

- RAM: 4 bytes of static data. One list is in memory at a time. The future of the task has 320 bytes on a 32-bit target while it waits. The task allocates a check only while the check runs.
- Flash memory: no increase with the feature off. With it, 22,860 bytes for the commands and 7,824 bytes for the task, measured on 26 December 2026 for `thumbv7em-none-eabihf` with `tools/size_probe`, before the rollback of record 0083 and with package_manager f474291a. That commit does not have the smaller parser of the list (package_manager#230).
- CPU time and network: one signature check for each list. Each package that differs costs six HTTPS requests and a read of the complete index, up to 256 KiB, also each hour for a refused package. A shared index for one check would remove these reads, but it needs a second path and more flash memory.
- Security and stability: the fleet key selects packages. An installation still needs the root key of a configured repository, the entry and the package key.
- Maintainability: the installation, the recovery and the repositories are the code of the other commands.

## Alternatives that were rejected

- The task in Core. Core must not depend on Applications, so it would need a general scheduler for one user.
- The task in Platforms. Each platform would then have its own copy of the interval and of the back-off, away from the tests of the installer.
- A packaged service that runs `package fleet apply`. Core gives each service a user that is not root, so it cannot change packages. The board also skips the packaged services after repeated resets, and then nothing could install the corrected version.
- A question about the fingerprint of a key that the server sends. Nobody can answer it on many devices.
- Fixed words for the reason of a failed package, for example `not-listed`. They cost at least 392 bytes of flash memory. The report of a device, which does not exist yet, can need them.
- The commands `package fleet join` and `leave` on the device. The commands of this feature then need 28,116 bytes of flash memory, and 19,924 bytes without them. A `join` that only reads a prepared file needs 23,588 bytes. These three sizes are from one computer, one package_manager commit and one day. Most devices get their fleet with the storage image, and `xila-package fleet device` makes the same files with the same check.

## Consequences

- A person who gives a device another fleet key copies the new files. The packages stay.
- `restart` in `fleet.json` must not be set on a device whose file system loses its writes at a restart, for example in RAM. The device installs the package again after each restart, and then restarts again.
- A download has a time limit for each read, but none for its complete duration. A very slow server can hold the package lock and delay the end of the task.
- A device without a saved list accepts each old list of the present key.
