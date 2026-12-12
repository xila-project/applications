# Design decisions

This folder holds the decision records of this repository. Each record is one Markdown file named `NNNN-short-title.md`, where `NNNN` is a four-digit number in date order inside this repository. A record states one design decision, the context, the reasons, the impact on the design priorities (RAM, flash memory, CPU time, security and stability, maintainability), the rejected alternatives and the consequences. The header of a record gives its status, its date, its source, the crates or packages it concerns (`Crates:`), and the event or measurement that should make someone revisit it (`Review trigger:`). Records are written in ASD-STE100 Simplified Technical English: one idea per sentence, short active sentences, present tense, the same term for the same concept, no em or en dashes. A record has `Source: Recorded (link)` when a pull request, issue, commit or document states the decision, or `Source: Inferred` when the code and the history show a deliberate choice without a recorded decision. Never rewrite an accepted record: a change of decision is a new record that supersedes the old one, and the old one gets `Superseded by NNNN`. The README of each crate links the records that list it in `Crates:`. Read this folder before you change a design that a record covers, and add or supersede a record when you make a design choice.

<<<<<<< HEAD
| Number | Title                                                                                               | Status   | Date       |
| ------ | --------------------------------------------------------------------------------------------------- | -------- | ---------- |
| 0001   | Run WebAssembly guests with Wasmi                                                                   | Superseded by 0047 | 2026-10-12 |
| 0002   | Keep the Wasm runtime and the guest API in Applications                                             | Accepted | 2026-10-27 |
| 0003   | Let each application own its launcher shortcut                                                      | Accepted | 2026-10-29 |
| 0004   | Install packages with a native command-line installer that quarantines and verifies at install time | Accepted | 2026-11-02 |
| 0005   | Release each Wasm application separately with release-plz and a signed bundle                       | Accepted | 2026-11-02 |
| 0006   | Resolve packages from several configured repositories                                               | Accepted | 2026-11-04 |
| 0007   | Provide all WASI Preview 1 imports, confined to preopened directories                               | Accepted | 2026-11-12 |
| 0008   | Write the accepted WebAssembly feature set out in the engine                                        | Accepted | 2026-11-13 |
| 0009   | Never start a guest with a granted identity                                                         | Accepted | 2026-11-22 |
| 0010   | Release the WebAssembly source bytes after compilation                                              | Accepted | 2026-11-22 |
| 0011   | Offer lazy translation with free translation fuel                                                   | Superseded by 0045 | 2026-11-22 |
| 0012   | Upgrade, remove and recover packages through journaled transactions                                 | Accepted (authorization superseded by 0026) | 2026-11-22 |
| 0013   | Link guests with byte-sized memory pages and a 32 KiB stack                                         | Superseded by 0037 | 2026-11-24 |
| 0014   | Shrink release guests with a size profile and wasm-opt                                              | Accepted (`build-std` rejection superseded by 0036) | 2026-11-24 |
| 0015   | Reserve one linear memory block per guest                                                           | Accepted | 2026-11-28 |
| 0016   | Share the JSON and HTTP response readers of the guests                                              | Accepted | 2026-11-28 |
| 0017   | The package front end also provides the read-only info and search commands                          | Accepted | 2026-11-22 |
| 0018   | Apache-2.0 licence with the crate manifest as single source                                         | Accepted | 2026-11-24 |
| [0019](0019-full-screen-shell-with-edge-gestures.md) | Use full-screen applications with edge navigation | Accepted | 2026-11-29 |
| [0020](0020-size-the-linked-hexdump-stack-from-measurements.md) | Size the linked hexdump stack from measurements | Accepted | 2026-11-29 |
| [0021](0021-optional-settings-network-tab.md) | Make the Settings Network tab optional | Accepted | 2026-11-29 |
| [0022](0022-look-up-executables-directly.md) | Look up executables directly | Accepted | 2026-11-30 |
| [0023](0023-task-metrics-as-fixed-size-records.md) | Give guests task metrics as fixed-size records | Accepted | 2026-12-02 |
| [0024](0024-draw-processor-history-from-byte-samples.md) | Draw processor history from byte samples | Accepted | 2026-12-02 |
| [0025](0025-limit-guest-task-metrics.md) | Limit access to guest task metrics | Accepted | 2026-12-02 |
| [0026](0026-require-root-for-system-changes.md) | Require root for package and time zone changes | Accepted | 2026-12-02 |
| [0027](0027-keypad-shortcuts-and-modal-ownership.md) | Keep a way out of every application on a keypad and leave modal keys to the modal | Accepted | 2026-12-06 |
| [0028](0028-name-tasks-and-count-devices-in-native-activity.md) | Name tasks and count devices in the native Activity application only | Accepted | 2026-12-06 |
| [0029](0029-bound-webassembly-guest-resources.md) | Bound WebAssembly source, linear memory and tables per guest | Accepted | 2026-12-07 |
| [0030](0030-wifi-shell-built-in.md) | Provide Wi-Fi commands in the command-line shell | Accepted | 2026-12-07 |
| [0031](0031-recover-interrupted-device-transfers.md) | Recover interrupted device transfers in the shell | Accepted | 2026-12-07 |
| [0032](0032-confirm-factory-reset-in-applications.md) | Confirm factory reset in the shell and Settings | Accepted | 2026-12-07 |
| [0033](0033-wait-for-window-events-and-signals.md) | Wait for window events and signals without polling | Accepted | 2026-12-07 |
| [0034](0034-release-the-graphics-lock-before-a-suspension.md) | Release the graphics lock before an await that can suspend | Accepted | 2026-12-08 |
| [0035](0035-box-shell-command-execution.md) | Allocate shell command futures when commands run | Accepted | 2026-12-08 |
| [0036](0036-standard-library-for-size-and-immediate-abort.md) | Build released guests with a standard library for size and abort on panic | Accepted | 2026-12-08 |
| [0037](0037-per-application-guest-stack.md) | Choose the WebAssembly guest stack size per application | Accepted | 2026-12-08 |
| [0038](0038-separate-window-notifications-from-shutdown-checks.md) | Separate window notifications from shutdown checks | Accepted | 2026-12-08 |
| [0039](0039-redraw-the-changed-command-line-suffix.md) | Redraw the changed command line suffix | Accepted | 2026-12-08 |
| [0040](0040-evaluate-wamr-classic-for-small-targets.md) | Evaluate WAMR classic for small targets | Superseded by 0047 | 2026-12-09 |
| [0041](0041-draw-serpent-with-objects.md) | Draw Serpent with LVGL objects and limit the line length | Accepted | 2026-12-09 |
| [0042](0042-select-webassembly-engines-at-registration.md) | Select WebAssembly engines at registration | Accepted | 2026-12-09 |
| [0043](0043-install-native-packages-like-webassembly-packages.md) | Install native packages with the rules of WebAssembly packages | Accepted | 2026-12-12 |
| [0044](0044-engine-neutral-wasi-host.md) | Write the WASI host once for every WebAssembly engine | Accepted | 2026-12-12 |
| [0045](0045-charge-lazy-translation-to-guest-fuel.md) | Charge lazy translation to the guest fuel | Accepted | 2026-12-12 |
| [0046](0046-resume-wamr-imports-with-their-result.md) | Resume a waiting WAMR import with its result | Accepted | 2026-12-12 |
| [0047](0047-run-guests-with-wamr-classic-by-default.md) | Run WebAssembly guests with the WAMR classic interpreter by default | Accepted | 2026-12-12 |
| [0048](0048-box-the-interactive-shell-command-line.md) | Box the command line of the interactive shell | Accepted | 2026-12-12 |
=======
| Number                                                             | Title                                                                                               | Status                                              | Date       |
| ------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------- | --------------------------------------------------- | ---------- |
| 0001                                                               | Run WebAssembly guests with Wasmi                                                                   | Superseded by 0047                                  | 2026-10-12 |
| 0002                                                               | Keep the Wasm runtime and the guest API in Applications                                             | Accepted                                            | 2026-10-27 |
| 0003                                                               | Let each application own its launcher shortcut                                                      | Accepted                                            | 2026-10-29 |
| 0004                                                               | Install packages with a native command-line installer that quarantines and verifies at install time | Accepted                                            | 2026-11-02 |
| 0005                                                               | Release each Wasm application separately with release-plz and a signed bundle                       | Accepted                                            | 2026-11-02 |
| 0006                                                               | Resolve packages from several configured repositories                                               | Accepted                                            | 2026-11-04 |
| 0007                                                               | Provide all WASI Preview 1 imports, confined to preopened directories                               | Accepted                                            | 2026-11-12 |
| 0008                                                               | Write the accepted WebAssembly feature set out in the engine                                        | Accepted                                            | 2026-11-13 |
| 0009                                                               | Never start a guest with a granted identity                                                         | Accepted                                            | 2026-11-22 |
| 0010                                                               | Release the WebAssembly source bytes after compilation                                              | Accepted                                            | 2026-11-22 |
| 0011                                                               | Offer lazy translation with free translation fuel                                                   | Superseded by 0045                                  | 2026-11-22 |
| 0012                                                               | Upgrade, remove and recover packages through journaled transactions                                 | Accepted (authorization superseded by 0026)         | 2026-11-22 |
| 0013                                                               | Link guests with byte-sized memory pages and a 32 KiB stack                                         | Superseded by 0037                                  | 2026-11-24 |
| 0014                                                               | Shrink release guests with a size profile and wasm-opt                                              | Accepted (`build-std` rejection superseded by 0036) | 2026-11-24 |
| 0015                                                               | Reserve one linear memory block per guest                                                           | Accepted                                            | 2026-11-28 |
| 0016                                                               | Share the JSON and HTTP response readers of the guests                                              | Accepted                                            | 2026-11-28 |
| 0017                                                               | The package front end also provides the read-only info and search commands                          | Accepted                                            | 2026-11-22 |
| 0018                                                               | Apache-2.0 licence with the crate manifest as single source                                         | Accepted                                            | 2026-11-24 |
| [0019](0019-full-screen-shell-with-edge-gestures.md)               | Use full-screen applications with edge navigation                                                   | Accepted                                            | 2026-11-29 |
| [0020](0020-size-the-linked-hexdump-stack-from-measurements.md)    | Size the linked hexdump stack from measurements                                                     | Accepted                                            | 2026-11-29 |
| [0021](0021-optional-settings-network-tab.md)                      | Make the Settings Network tab optional                                                              | Accepted                                            | 2026-11-29 |
| [0022](0022-look-up-executables-directly.md)                       | Look up executables directly                                                                        | Accepted                                            | 2026-11-30 |
| [0023](0023-task-metrics-as-fixed-size-records.md)                 | Give guests task metrics as fixed-size records                                                      | Accepted                                            | 2026-12-02 |
| [0024](0024-draw-processor-history-from-byte-samples.md)           | Draw processor history from byte samples                                                            | Accepted                                            | 2026-12-02 |
| [0025](0025-limit-guest-task-metrics.md)                           | Limit access to guest task metrics                                                                  | Accepted                                            | 2026-12-02 |
| [0026](0026-require-root-for-system-changes.md)                    | Require root for package and time zone changes                                                      | Accepted                                            | 2026-12-02 |
| [0027](0027-keypad-shortcuts-and-modal-ownership.md)               | Keep a way out of every application on a keypad and leave modal keys to the modal                   | Accepted                                            | 2026-12-06 |
| [0028](0028-name-tasks-and-count-devices-in-native-activity.md)    | Name tasks and count devices in the native Activity application only                                | Accepted                                            | 2026-12-06 |
| [0029](0029-bound-webassembly-guest-resources.md)                  | Bound WebAssembly source, linear memory and tables per guest                                        | Accepted                                            | 2026-12-07 |
| [0030](0030-wifi-shell-built-in.md)                                | Provide Wi-Fi commands in the command-line shell                                                    | Accepted                                            | 2026-12-07 |
| [0031](0031-recover-interrupted-device-transfers.md)               | Recover interrupted device transfers in the shell                                                   | Accepted                                            | 2026-12-07 |
| [0032](0032-confirm-factory-reset-in-applications.md)              | Confirm factory reset in the shell and Settings                                                     | Accepted                                            | 2026-12-07 |
| [0033](0033-wait-for-window-events-and-signals.md)                 | Wait for window events and signals without polling                                                  | Accepted                                            | 2026-12-07 |
| [0034](0034-release-the-graphics-lock-before-a-suspension.md)      | Release the graphics lock before an await that can suspend                                          | Accepted                                            | 2026-12-08 |
| [0035](0035-box-shell-command-execution.md)                        | Allocate shell command futures when commands run                                                    | Accepted                                            | 2026-12-08 |
| [0036](0036-standard-library-for-size-and-immediate-abort.md)      | Build released guests with a standard library for size and abort on panic                           | Accepted                                            | 2026-12-08 |
| [0037](0037-per-application-guest-stack.md)                        | Choose the WebAssembly guest stack size per application                                             | Accepted                                            | 2026-12-08 |
| [0038](0038-separate-window-notifications-from-shutdown-checks.md) | Separate window notifications from shutdown checks                                                  | Accepted                                            | 2026-12-08 |
| [0039](0039-redraw-the-changed-command-line-suffix.md)             | Redraw the changed command line suffix                                                              | Accepted                                            | 2026-12-08 |
| [0040](0040-evaluate-wamr-classic-for-small-targets.md)            | Evaluate WAMR classic for small targets                                                             | Superseded by 0047                                  | 2026-12-09 |
| [0041](0041-draw-serpent-with-objects.md)                          | Draw Serpent with LVGL objects and limit the line length                                            | Accepted                                            | 2026-12-09 |
| [0042](0042-select-webassembly-engines-at-registration.md)         | Select WebAssembly engines at registration                                                          | Accepted                                            | 2026-12-09 |
| [0043](0043-install-native-packages-like-webassembly-packages.md)  | Install native packages with the rules of WebAssembly packages                                      | Accepted                                            | 2026-12-12 |
| [0044](0044-engine-neutral-wasi-host.md)                           | Write the WASI host once for every WebAssembly engine                                               | Accepted                                            | 2026-12-12 |
| [0045](0045-charge-lazy-translation-to-guest-fuel.md)              | Charge lazy translation to the guest fuel                                                           | Accepted                                            | 2026-12-12 |
| [0046](0046-resume-wamr-imports-with-their-result.md)              | Resume a waiting WAMR import with its result                                                        | Accepted                                            | 2026-12-12 |
| [0047](0047-run-guests-with-wamr-classic-by-default.md)            | Run WebAssembly guests with the WAMR classic interpreter by default                                 | Accepted                                            | 2026-12-12 |
>>>>>>> f3e46d5 (docs(decisions): correct record 0047 after the board-side review)
