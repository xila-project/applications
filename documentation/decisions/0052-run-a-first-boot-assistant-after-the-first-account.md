# 0052. Run a first boot assistant after the first account

- Status: Accepted
- Date: 2026-12-18
- Source: Recorded ([Issue 529](https://github.com/xila-project/applications/issues/529))
- Crates: xila-settings, xila-graphical-shell
- Review trigger: Core gives runtime language selection ([Core issue 444](https://github.com/xila-project/core/issues/444)), or a board with a screen cannot fit the assistant

## Context

After the first account is created at login, the device has no network and the default time zone. The user must find Settings to change them. Features that need the network fail until then. Settings already has a Wi-Fi panel and a time zone section.

## Decision

1. The graphical shell opens the assistant at the login of an account in the `sudo` group while the marker is absent. The first account is in that group, so the assistant first opens after the login screen creates it. The assistant has a Wi-Fi step and a time zone step. A button skips each step. A device without a Wi-Fi station interface has the time zone step only.
2. `xila-settings` holds the assistant. It builds the Wi-Fi panel and the time zone section of Settings, so the firmware has one copy of their code.
3. The Cargo feature `first-boot-assistant` of `xila-graphical-shell` adds it. The feature is off by default. Board crates choose it.
4. The assistant runs before the session of the account starts. The login task is still root, which the time zone needs.
5. The marker file `/configuration/applications/first_boot_assistant` records that the assistant closed. A factory reset empties `/configuration/applications`, so Core does not need a change. An account reset keeps the file, because the network and time zone settings stay.

## Impact on the design priorities

- RAM: the assistant allocates only while it is open. The login structure grows by two words.
- Flash memory: the feature adds 12,656 bytes to the WT32-SC01 Plus application image and 16 bytes of static RAM (measured on 2026-12-18 with the Espressif Rust 1.100.0 toolchain, profile `release-embedded`, against the same build without the feature). The issue estimated 4 to 8 KB.
- CPU time: while the assistant is open, the shell loop reads the Wi-Fi state each 250 ms, as Settings does.
- Security and stability: a person who just logged in with an account of the `sudo` group changes system settings as root, as that account can with `sudo`.
- Maintainability: the login screen has one more state.

## Alternatives that were rejected

- Start the Settings executable with an argument. The shell would need the path of Settings, which the platform chooses, and the window would belong to another task.
- A notice on the desktop that opens Settings. It guides less, and the user is not root.
- Keep the marker in `/configuration/system`. Core would need to remove it at a factory reset, which costs code on boards without the assistant.

## Consequences

If the device loses power while the assistant is open, the marker is absent, so the assistant opens again at the next login of an account in the `sudo` group. A device that had an account before it got the feature opens the assistant once in the same way. If the write of the marker fails, the session starts, and the assistant opens again at the next such login. The command line shell does not run the assistant.

A skip is final: the assistant writes the marker. Settings shows the time zone read-only to a user that is not root ([Issue 302](https://github.com/xila-project/applications/issues/302)). On a board without the `time_zone` shell command, as both WT32-SC01 boards, the time zone then stays UTC. A factory reset does not set the time zone. It removes the marker, so the assistant opens again after the creation of the first account.
