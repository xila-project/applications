# System activity (native)

System activity is a native Rust Xila application, mounted at
`/applications/executables/activity` by the native example. It uses
`ExecutableTrait` and Xila graphics directly; no WebAssembly module is built or
loaded for it. A fresh native seed includes its desktop shortcut. Existing disks
can launch it from Terminal with `/applications/executables/activity`, or regenerate a separate seed/disk.

Launch with `/applications/executables/activity --interval-ms 250`. The default refresh is 1000 ms; accepted
values are 100-10000 ms. The segmented control in the header selects 250 ms, 1 s
or 2 s. Sampling
and event waits use async timers; provider reads happen outside the graphics
lock. Window events do not reset the sampling deadline.

## Interface

Uptime, registered tasks and allocator usage are shown as cards; the memory card
adds the share of the reported capacity as a bar. A processor load card shows the
total load and, with several executors, the load of each one. It shows `...`
until the second sample, and "Unavailable" when the system collects no task
metrics. Activity does not list tasks, so it shows no load per task. A line chart keeps the last 60
allocator samples and scales its axis to them, so the 4 KiB demo is visible. The
demo workload is toggled with a switch, which returns to off when the workload
stops on its own. Windows smaller than 560×360 use a denser layout and scroll.

## Metric sources and limits

| Metric | Source | Meaning |
| --- | --- | --- |
| Uptime | `ExecutableContext.time_manager.uptime()` | Elapsed monotonic time since Xila time manager initialization, unaffected by UTC adjustments |
| Registered tasks | `task::Manager::get_task_count()` | Current registry entries, including root and runtime tasks; no tree walk or allocation |
| Allocator used bytes | `memory::global_manager().get_used()` | Xila allocator usage, not process RSS or per-app memory |
| Allocator capacity | `memory::global_manager().get_total_size()` | Reported allocator capacity; unavailable when zero or inconsistent |
| CPU load | `task::Manager::get_metrics()` | Share of the last sample window that each executor spent busy; the total is the mean over the executors |
| Registered devices | No suitable provider | Not shown |

### Processor load

Core collects task metrics only with the `xila/task_metrics` feature, which the
platform selects. Without it, `get_metrics()` returns `None`. Activity computes
loads from two successive samples with `libraries/task_metrics`: `1 - Δidle /
Δtimestamp` when the platform measures the idle time of the executor, else
`Δbusy / Δtimestamp`, which then counts only task polls. Busy time is wall-clock
time inside polls, not processor time. A refresh that a control forces less than
50 ms after the previous one keeps the previous loads. Activity keeps 32 bytes
of counters for each executor between samples. Each sample allocates the task
list of Core's snapshot, including every task name, and frees it before drawing.

Samples are observations taken in sequence, not an atomic system snapshot.
Native allocation regions may be retained after freeing, so capacity can grow
without shrinking. This is a demo dashboard, not a hardware memory/CPU profiler.
New metrics should read subsystem providers in the sampling loop, preserve an
explicit unavailable state, and document their scope here.

## Bounded workload

Turning the demo switch on retains a fallibly allocated 4096-byte buffer inside the app. Its
async loop mutates at most 512 bytes per 25 ms batch and stops automatically
after 10 seconds. Missed batches are skipped rather than replayed. Switching off, window
close and app cancellation immediately drop the owned buffer; no demo task or
executor pool is spawned. Repeated starts cannot create concurrent workloads in
one window. Allocation failure is shown without taking down the dashboard. The
extra buffer makes memory usage observable without a busy loop or privileges.

## Native smoke test

Build a fresh native image (`mise run image:native`) and run:

```sh
cargo run -p xila-native-example --bin native_example -- \
  --display-driver headless --resolution 800x600 --no-network \
  --seed-image target/seed/native/seed.img --disk-path /tmp/activity-demo.img
```

Use a new disk path to avoid modifying an existing installation. Log in as the
seeded `administrator`. The account has no password: the first login asks for
a new password and its confirmation before the session starts. Then open
System activity on the desktop.
Use the Debug client as the same OS user:

```sh
cargo run -p xila-drivers-native --bin xila-debug -- ui-tree
cargo run -p xila-drivers-native --bin xila-debug -- diagnostics
cargo run -p xila-drivers-native --bin xila-debug -- screenshot /tmp/activity.png
```

Check increasing uptime across two refreshes, nonzero task and allocator values,
and a processor load, or "Unavailable" on a build without `xila/task_metrics`. Change Refresh and observe continued updates.
Start/stop/restart the demo; allocator usage should rise while running and
return near its previous value after Stop or the 10-second limit. Registered
task count remains unchanged because the work runs inside the app task. Close
while running and confirm the dashboard task disappears while the shell remains
responsive. Swipe up from the bottom edge and hold to open the overview.
Swipe the application card up to request closure. Pointer/key commands are documented in the native example README.

Automated workload/configuration and registry tests:
`cargo test -p xila-activity --lib`, `cargo test -p xila-task-metrics` and
`cargo test -p xila-task --lib task_count_tracks_registration_and_completion`.

### Observed Linux smoke result

On the headless native target at 800×600 with networking disabled and a fresh
seeded disk, uptime advanced from 105 to 107 seconds while open. Registered task
count stayed at six during the in-app demo. Allocator usage changed from 625464
to 629568 bytes while running and returned to 625464 after Stop; automatic stop
also returned to that baseline. A separate launch with `--interval-ms 10000`
processed rapid Start/Stop within 0.65 s and closed while running within 0.33 s
(measured host-client round trips, not a latency guarantee). No MCU hardware or
non-Linux platform claim is made by this smoke test.

UI and launcher catalogs cover English, French, Spanish, German, Brazilian
Portuguese, Italian, Polish and Simplified Chinese. They use nested JSON with
stable semantic keys and preserve numeric placeholders. CI validates each
primary locale through `[package.metadata.i18n].strict = true`.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0023. Give guests task metrics as fixed-size records](../../documentation/decisions/0023-task-metrics-as-fixed-size-records.md)
