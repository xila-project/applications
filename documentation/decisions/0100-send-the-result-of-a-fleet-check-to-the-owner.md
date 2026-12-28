# 0100. Send the result of a fleet check to the owner

- Status: Proposed
- Date: 2026-12-26
- Source: Recorded (https://github.com/xila-project/package_manager/issues/204)
- Crates: `xila-package-application`
- Review trigger: the installer gets typed errors, a device gets its own key, the HTTPS device keeps a connection for a second request, or a list can have settings

## Context

A device follows the list of its fleet (record 0082). The owner of many devices sees a failed package only on the device itself. [package_manager decision 0045](https://github.com/xila-project/package_manager/blob/main/documentation/decisions/0045-report-the-result-of-a-fleet-list.md) defines a report. This record defines when and how the device sends it.

## Decision

- **Feature.** The Cargo feature `fleet-report` contains all the code. It is off by default and enables `fleet`.
- **Destination.** Root writes `/configuration/system/packages/fleet.report` with the HTTPS address and the credential. Without this file, the device sends nothing. No list can create or change it. The credential of the fleet source is not used, because the receiver can be another server.
- **Content.** The device compares the saved list with the installed packages after the check, so the report shows the state that a power cut or a recovery left. The check gives only the reasons. If the check got no usable list, it compared nothing, and the report has no differences. The device writes the text while it holds the package lock, so that no other command changes a package at the same time. A package of the `remove` part that is still installed has the reason `removal-pending`. With all the packages correct, the result is `restart-needed` while a service still runs its previous program.
- **Reasons.** The installer gives its problems as texts. One table maps a part of each text to a fixed word. The installer writes the text with the same constant or literal that is in the table, so a changed text changes the two. Each refusal of a file contains ` rejected: ` (record 0107), which gives `verification-failed`. Three parts come from the package manager library, and a test compares them with its errors. A text without an entry gives `failed`. The complete text stays on the device.
- **Problem of the device.** The result is `list-unavailable` only for a problem of the connection or of the server. Another problem before the comparison gives `failed`, for example a full storage, an invalid credential, the files of two fleets, or a failed recovery, which stops each check. The device sends no report when `fleet.json` is damaged, because it does not know its fleet, and when another package command runs. A missing report is thus also a signal for the owner.
- **Firmware.** The report has the target and the version of Xila. The installer does not know the name of the board.
- **Time.** The device sends a report when its content differs from the last one, and again after 22 hours. The task of record 0082 repeats the check each hour, so the owner gets a minimum of one report each day. The report has no timer. Its time comes from the check, which starts after a random delay at the boot and gets a random addition each hour. Thus the devices of a building do not send at the same time.
- **Retry.** One check sends at most one report. After three failed attempts for the same content, the device waits until the 22 hours end. After a failed connection to the fleet source, the device does not contact the same server for the report.
- **State.** The digest, the time and the number of attempts are in RAM. A device thus sends a report after each start, and it writes nothing to the flash memory.
- **Order.** The device sends the report after it closed the connection of the check, released the package lock and selected the new native programs. Two TLS connections at the same time need 22.8 KB to 34.2 KB of heap more ([core#1607](https://github.com/xila-project/core/issues/1607)), and a slow receiver must not block another package command. The task of record 0082 sends the report before it requests a restart, because the signal of the restart ends the request.
- **Time limit.** The complete request has 30 seconds. The HTTPS device permits 15 seconds for the connection and 15 seconds for each read, so a slow or hostile receiver could keep the request open without an end, and the task that repeats the check would stop. The two usual limits together are 30 seconds. A termination signal ends the request at once.
- **Failure.** A failed report is one line in the log. It changes no package, no output and no exit code. The device refuses each redirect, because it could send the credential to another server. It accepts each answer from 200 to 299 and does not read its body.

## Impact on the design priorities

- RAM: 12 bytes of static data. The report is one text of at most 2,048 bytes, and the HTTPS device makes one copy of the request. The future of the report is on the heap only while it runs.
- Flash memory: 10,396 bytes for `thumbv7em-none-eabihf`, measured with the size probe (325,740 bytes without the feature, 336,136 bytes with it). The probe does not contain the task of record 0082, so its calls are not in this number. Without the feature, the installer does not grow (325,812 bytes before). A part of a message that `format!` completes is thus a literal and not a constant: the constants added 216 bytes to each installer.
- CPU time and network: a comparison and a digest for each check, and one HTTPS request for each report.
- Security: the report gives information only. No answer of the receiver has an effect.

## Alternatives that were rejected

- Typed errors in the installer. Each function of the installation would change, also on a board without a fleet. This can come later, and the words stay the same.
- The report in the same connection as the list. The receiver can be another server, and the result exists only after the installation.
- A separate timer for the daily report. It adds a task and its stack, and the check already runs each hour.
- The last report in a file. It would save one report after a restart, and it would wear the flash memory.
- A repetition until the receiver answers. A receiver that is off for a day would get the requests of all the devices each hour.

## Consequences

- `package fleet apply` can end up to 30 seconds later. It shows its normal output before the request. The last line of a failed check, for example the number of failed packages, comes after the request.
- The time limit is only for the report. A slow fleet source or registry can still keep a check open, because the HTTPS device has no limit for a complete answer ([platforms#829](https://github.com/xila-project/platforms/issues/829)).
- A change that a person makes with another package command is in the report of the next check.
- While the task waits after refused archives (record 0082), it makes no comparison and sends no report. The report is then at most one day and one check late.
