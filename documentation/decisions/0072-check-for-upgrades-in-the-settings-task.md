# 0072. Check for package upgrades in the Settings task

- Status: Accepted
- Date: 2026-12-24
- Source: Recorded ([Issue 570](https://github.com/xila-project/applications/issues/570))
- Crates: xila-settings, xila-package-application
- Review trigger: a periodic check as a service, or a `package` command that Settings cannot link. Measure the cost of flash memory, RAM, stack and signature check before a board enables the feature.

## Context

Settings shows the number of packages with an upgrade. The check reads signed metadata from each recorded repository. A request can take many seconds. The interface must stay responsive, and the check must stop when the user leaves the page.

## Decision

- The Cargo feature `package-upgrade-count` of `xila-settings` adds the line to the About tab. It is off by default.
- The package library gives `count_upgrades`. It runs the check of each package that `package list --upgradable` runs.
- The Settings task polls the check beside its wait for window events. No new task exists.
- Settings drops the check when the user leaves the tab. The drop closes the HTTPS device, and the device cancels its request.

## Impact on the design priorities

- Flash memory: without the feature, none. With the feature, Settings calls code that the `package` command already links. Not measured.
- RAM: the check lives on the heap while it runs. It needs the same memory as the command, at most one repository index at a time. Not measured.
- CPU time: one check each time the user opens the tab. None at other times.
- Security and stability: the check saves nothing and takes no lock. The signatures are verified as in the command.
- Maintainability: Settings depends on the package library.

## Alternatives that were rejected

- Start `package list --upgradable` and count its lines. A stop request does not end a request that waits for the server. The exit status does not separate a lost network from another failure.
- A second task for the check. It needs a task and a channel, and it still must drop the check to stop it.

## Consequences

- The signature check is synchronous. It delays the window while it runs.
- Firmware with the feature also links the package library. A board enables the feature only when it has the `package` command.
- The check progresses only while the Settings task waits for events. It pauses while the task runs another operation, such as a refresh of the network list.

## References

- [Issue 570](https://github.com/xila-project/applications/issues/570)
- [Decision 0034](0034-release-the-graphics-lock-before-a-suspension.md)
