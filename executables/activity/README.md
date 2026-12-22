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

Uptime, registered tasks and allocator usage are shown as cards; the tasks card
adds the number of registered devices and the memory card
adds the share of the reported capacity as a bar. A line chart keeps the last
60 allocator samples and scales its axis to them.

The processor card shows the total load and the load of each executor. It shows
`...` for the total until it has enough samples, and "Unavailable" when the
system collects no task metrics. The labels use executor numbers because the
metrics do not report the mapping between executors and processor cores. The
number of an executor is the number of its chart slot, so the number and the
color of an executor stay the same while the executor exists. Another executor
can reuse the number of an executor that disappeared.

The processor chart keeps the last 60 samples on a fixed 0 to 100 percent axis.
It charts up to four executors. Each series holds one byte per sample, uses the
same color as its label, and is freed when the executor disappears. Executors
above the chart limit still have labels. Missing loads leave gaps in the chart.
The tasks card lists the five busiest tasks of the last window, each with its
name and its share of the time of its executor. A task needs at least one
percent to appear. The card shows `...` until two samples exist, and a message
when no task reaches one percent. A task name that Core does not return appears
as `#` and the task identifier. Names are cut at 24 bytes.

Windows smaller than 560×360 use a denser layout and scroll.

### Heap regions

The optional `heap_statistics` Cargo feature adds a Heap regions card below
the summary cards. It shows free bytes, the largest free block in bytes and
the free block count for each initialized region. Region numbers are the
allocator's zero-based indices. The card shows "Unavailable" when the board's
allocator does not supply region data.

Each refresh reads one region at a time. The largest block shows the raw
free span. The allocation size, alignment and capabilities can limit what a
specific request can use.

## Stop a task

The default `process-control` Cargo feature adds the **Next task** and
**Stop** buttons. **Next task** selects a registered task by identifier,
including tasks that are idle or have no metrics. **Stop** sends Termination
and waits one second. If the task is still registered, Activity sends Kill
and reports that exit is unconfirmed. The task owner and root can use
**Stop**. Both signals require the selected task to check for signals.
Activity, Files, Settings and Terminal do not check for signals yet
([#545](https://github.com/xila-project/applications/issues/545)), so
**Stop** on one of them always reports that exit is unconfirmed, and the
application stops only when it exits.

## Metric sources and limits

| Metric | Source | Meaning |
| --- | --- | --- |
| Uptime | `ExecutableContext.time_manager.uptime()` | Elapsed monotonic time since Xila time manager initialization, unaffected by UTC adjustments |
| Registered tasks | `task::Manager::get_task_count()` | Current registry entries, including root and runtime tasks; no tree walk or allocation |
| Allocator used bytes | `memory::global_manager().get_used()` | Xila allocator usage, not process RSS or per-app memory |
| Allocator capacity | `memory::global_manager().get_total_size()` | Reported allocator capacity; unavailable when zero or inconsistent |
| CPU load | `task::Manager::sample_metrics()` | Share of the last sample window that each executor spent busy; the total is the mean over the executors |
| Busiest tasks | `task::Manager::sample_metrics()`, `task::Manager::get_name()` | Share of the time of its executor in the last window, from `task_shares`; the name is read once when the task enters the list |
| Registered devices | Directory `/devices` | Number of nodes `/devices/<class>/<name>`, counted every 5 seconds; "-" when the directory is not readable |

### Processor load

Core collects task metrics only with the `xila/task_metrics` feature, which the
platform selects. When the feature is off, Activity shows an unavailable label
in place of the processor card. Activity samples up to four executors into
fixed storage and requests no task records. It computes the total as the mean
of the sampled executor loads.

Activity computes loads from two samples with `libraries/task_metrics`. It
uses `1 - Δidle / Δtimestamp` when the platform measures executor idle time.
Otherwise, it uses `Δbusy / Δtimestamp`. Busy time is wall-clock time in task
polls. A busy sample or a refresh less than 50 ms after the previous sample
keeps the previous loads and adds no chart sample. Activity keeps 32 bytes
of counters for each executor and 32 bytes for each task between samples. It
reads at most 32 tasks, in identifier order, as one call with the executors.
The task list needs about 1.3 KiB of state and about 2.6 KiB of stack during a
sample. Both are zero without task metrics.

Samples are observations taken in sequence, not an atomic system snapshot.
Native allocation regions may be retained after freeing, so capacity can grow
without shrinking.
New metrics should read subsystem providers in the sampling loop, preserve an
explicit unavailable state, and document their scope here.

## Native smoke test

Run the commands of this section from the Platforms repository root. Build a
fresh native image (`mise run image:native`). Create a directory for the smoke
test and start Xila:

```sh
mkdir -p ~/.cache/applications-scratch
cargo run -p xila-native-example --bin native_example -- \
  --display-driver headless --resolution 800x600 --no-network \
  --seed-image target/seed/native/seed.img --disk-path "$HOME/.cache/applications-scratch/activity.img"
```

Use a new disk path to avoid modifying an existing installation. The fresh
disk has no account yet: the first login asks for a user name, a new password
and its confirmation, and creates the first account in the `sudo` group. Then
open System activity on the desktop.
Run the Debug client in the Platforms repository, as the same host OS user as
the native runtime:

```sh
cargo run -p xila-drivers-native --bin xila-debug -- ui-tree
cargo run -p xila-drivers-native --bin xila-debug -- diagnostics
cargo run -p xila-drivers-native --bin xila-debug -- screenshot "$HOME/.cache/applications-scratch/activity.png"
```

Check increasing uptime across two refreshes, nonzero task and allocator values,
and a processor load, or "Unavailable" on a build without `xila/task_metrics`.
When metrics are available, check that the number of colored series matches the
number of colored executor labels. Change Refresh and observe continued updates.
Close Activity and confirm the task disappears while the shell remains responsive.
Swipe up from the bottom edge and hold to open the overview.
Swipe the application card up to request closure. Pointer/key commands are documented in the native example README.

Automated configuration and registry tests: in this repository, run
`cargo test -p xila-activity --lib` and `cargo test -p xila-task-metrics`. In the
Core repository, run
`cargo test -p xila-task --lib task_count_tracks_registration_and_completion`.

UI and launcher catalogs cover English, French, Spanish, German, Brazilian
Portuguese, Italian, Japanese, Polish and Simplified Chinese. They use nested JSON with
stable semantic keys and preserve numeric placeholders. CI validates each
primary locale through `[package.metadata.i18n].strict = true`.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0023. Give guests task metrics as fixed-size records](../../documentation/decisions/0023-task-metrics-as-fixed-size-records.md)
- [0024. Draw processor history from byte samples](../../documentation/decisions/0024-draw-processor-history-from-byte-samples.md)
- [0028. Name tasks and count devices in the native Activity application only](../../documentation/decisions/0028-name-tasks-and-count-devices-in-native-activity.md)
