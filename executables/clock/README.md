# Clock for Xila

A graphical Rust/Wasm Clock application using Xila's LVGL bindings and shared
Shadcn theme. This is the first increment of [#310](https://github.com/xila-project/core/issues/310).

## Available views

- **Clock:** local date and time with the zone abbreviation (for example
  `CET`), with a saved 12/24-hour switch and a saved **Republican calendar**
  switch. Wide windows frame the time with a seconds ring.
- **Date:** a date picker for the days from 1790 to 2299, in the calendar of
  the switch. It always shows the selected day in both calendars, so it converts
  in the two directions. The French Republican date starts on 22 September 1792.
  The rollers exist only while the tab is active, so that they use host memory
  only then; after a swipe, they appear when the scroll ends. The selected day
  stays when you leave the tab; a selection of today follows the date. Without a
  valid clock, it starts on 1 January 1970. The date in the Clock tab is plain
  text: a guest cannot select a tab.
- **Alarm:** one saved alarm. Hour and minute come from wrapping rollers, and
  weekday chips select repeat days (none means a one-time occurrence). Actions
  enable, disable or delete it; a ringing alarm offers a five-minute snooze and
  dismiss.
- **Stopwatch:** start/pause/resume/reset and up to 32 cumulative lap times,
  newest first, in a card that appears with the first lap.
- **Timer:** one countdown, from one second to 23:59:59, picked on hour, minute
  and second rollers. A running, paused or finished countdown shows a progress
  ring with the time left, plus pause/resume, restart and cancel.

Alerts (alarm ringing, timer finished, snoozed, settings not saved) appear in a
banner above the tabs only while they apply. Windows smaller than 560×360 use a
compact arrangement: smaller tab titles, top-aligned scrolling tabs and smaller
rings. Controls use buttons, rollers, a switch and theme variants, so no
keyboard is required. The host supplies the UTC date/time, including whether
its clock is set correctly.

## Time zone

Clock shows local time in the system time zone. Xila gives every task the
POSIX TZ string of the zone in the `TZ` environment variable (set in Settings
or with the `time_zone` command), and Clock reads it through WASI once, when
it starts: a change applies when Clock starts again. Without `TZ`, or with a
string that does not parse, Clock uses UTC. Conversions use `xila-time-zone`
with no zone table, which adds about 8 KB to the guest (125,934 to 134,184
bytes for `release-wasm`).

## Republican calendar

The **Republican calendar** switch in the Clock tab selects the calendar for each
date in Clock. The setting is saved and is off at first.

- On: the main date in the Clock tab is Republican, with the name of the day,
  for example `2 Nivose 235, Houille`. A wide window puts the name on a second
  line. The Gregorian date is small below. The date changes at local midnight. The
  next alarm shows its Republican date, after the usual weekday. The Date tab
  selects by day, month and year of the Republican calendar.
- Off: Clock shows Gregorian dates only, except the second line of the Date tab.
- The complementary days are the thirteenth month, `Sansculotides`: its day list
  has 5 entries, or 6 in a sextile year.
- A change of the setting keeps the selected day. The Republican rollers cannot
  show a day before 22 September 1792: they show 1 Vendemiaire 1, and the
  selected day does not change until you move a roller.
- The Republican rollers cover the same days as the Gregorian rollers, up to
  31 December 2299. A later selection moves back to that day.
- The weekdays of an alarm are the seven usual ones, and hours are the usual
  hours.

The library `calendrier` computes the dates from the astronomical equinoxes of
the Observatoire de Paris. The names are French in all languages. Only French
builds show the accents, because the fonts of the other builds do not have all
these letters.

The Cargo feature `republican_calendar` is on by default. Without it, Clock
keeps the Date tab, and the module is 15,729 bytes smaller (111,989 to
96,260 bytes).

## Build and run

From the repository root, in the configured development shell:

```sh
cargo build -p xila-clock --target wasm32-wasip1 --profile release-wasm
```

The native and browser seed images include the Clock package and its launcher
shortcut. In the Platforms repository, run `mise run image:native` or
`mise run image:browser` to prepare the seed image. Start with a new disk, then
open **Clock** from the launcher. See the
[native instructions](https://github.com/xila-project/platforms/blob/main/examples/native/README.md)
and the
[browser instructions](https://github.com/xila-project/platforms/blob/main/examples/wasm/README.md).

An installed Clock runs from its bundle. Run this command in **Xila's shell**:

```sh
wasm /applications/bundles/dev.xila.clock/executables/clock.wasm
```

For a development launch, load `target/wasm32-wasip1/release-wasm/clock.wasm`
into the VFS at `/applications/executables/clock`. The runner refuses a file
outside an installed package without `--developer-mode`:

```sh
wasm --developer-mode /applications/executables/clock
```

The launcher discovers Clock from its installed bundle's `shortcuts/main.json` (see
[Shell shortcuts](../../documentation/shell-shortcuts.md)); running the guest never
installs or creates a shortcut. The runner provisions a writable
`<home>/applications/dev.xila.clock/configuration` directory in each user's home
(`/users/<user name>` for new accounts).

## Timing and lifecycle

Stopwatch, countdown and snooze durations use the WASI monotonic clock. They are
computed from elapsed time/deadlines, not UI refresh counts, so delayed rendering
or changing tabs does not lose time. WASI clock reads and absolute clock polls
use the same executor clock; wall-clock corrections do not move their deadlines.
Suspend behavior depends on the platform's Embassy clock driver.

Alarms use local wall time. A new one-time alarm targets the next matching
local time, including tomorrow if today's time has passed. Repeating weekdays
use Monday through Sunday, in local days. At a daylight saving change:

- a local time that is skipped (02:30 when 02:00 becomes 03:00) rings after the
  change, as late as the skipped time: at 03:30, as POSIX `mktime` does;
- a local time that happens twice (02:30 when 03:00 becomes 02:00) rings once,
  at its first occurrence.

When Clock starts with another time zone, a saved alarm in the future is
scheduled again for the new zone; an occurrence already due is kept, so that it
still rings once. A delayed check or restart coalesces missed occurrences
into **one** alert; it does not replay every missed day. A backward correction
waits for the already scheduled occurrence and does not replay a fired alarm.
Changing an alarm and saving it creates a new schedule. Alarm state is persisted
when an occurrence fires; if that write fails, a future launch may replay it.

Alerts are **in-app**: the banner, plus a tone while the alarm rings or the timer
is finished. The tone (two 150 ms, 880 Hz beeps per second, `src/sound.rs`) plays
through `/devices/audio/playback` and stops on dismiss or snooze; without an audio
device the alert stays visual. While it plays, the event loop waits 5 ms between
turns to keep the device queue filled. Alerts keep counting when
another tab/window is focused while the process runs, but a hidden window does not
provide a system notification. Closing Clock stops delivery; after relaunch, saved
overdue alarms are handled as described above. Timers, stopwatch, laps and snooze
are deliberately not restored after process exit or reboot. There is no
wake-from-sleep, powered-off alarm, or host background alarm service in this increment.

Between events, Clock waits for a window event with a timeout. The timeout ends
at the next second, at the next tenth while the visible stopwatch runs, or at the
end of the running timer, whichever is first. It is 5 ms while the tone plays.
Normal display updates occur once per second; the visible stopwatch uses tenths
of a second. Only changed labels in the active view and the alert banner
are sent to LVGL. Input work per turn and retained laps are bounded. Delivery is
subject to executor scheduling; this is not a real-time alarm guarantee.

## Settings and storage

The initial settings are shared by the device, in
`<home>/applications/dev.xila.clock/configuration/settings.0` and `settings.1`; use a single Clock
instance when editing settings. Each record is 38 bytes (generation, versioned
payload, checksum), and reads use fixed buffers. Writes alternate slots so a torn
or corrupt latest record can fall back to the previous valid one. Settings are
written on edits and alarm occurrences, never on every time/display update.

If neither existing record is valid or accessible, the app shows a persistence
warning, starts with alarms disabled, and leaves those records untouched.
The current WASI filesystem interface has no sync/rename support; this is
recovery from a detectable partial write, not a guarantee of durability through
power loss. Shared storage also does not serialize concurrent app instances.

## Follow-up work in #310

- Saved city/world clocks.
- Multiple alarms with labels, user-scoped settings, and concurrent editing.
- Host-owned scheduling/notifications for delivery after the guest exits, plus
  platform-specific RTC wake capabilities.
- Blocking guest event waits, interactive display verification, constrained-target
  validation, and measured CPU/RAM consumption of representative app workloads.

## Validation

```sh
cargo test -p xila-clock
cargo clippy -p xila-clock --all-targets --target wasm32-wasip1 -- -D warnings
cargo test -p xila-wasm --lib --features graphics,xila/graphics_rendering_xrgb8888
```

The pure timing models accept supplied timestamps for deterministic tests of
delayed checks, pause/resume, recurrence, clock corrections, and snooze. Storage
tests cover recovery from a corrupt latest record. Wasmi tests check installation
and run the real guest on a headless LVGL display: stopwatch laps, countdown
completion, saving/reloading alarms as a normal user, and window cleanup.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
- [0061. Show the French Republican date in Clock](../../documentation/decisions/0061-show-the-republican-date-in-clock.md)
