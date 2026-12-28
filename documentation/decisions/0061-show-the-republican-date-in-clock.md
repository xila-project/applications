# 0061. Show the French Republican date in Clock

- Status: Proposed
- Date: 2026-12-23
- Source: Recorded ([Issue 663](https://github.com/xila-project/applications/issues/663))
- Crates: xila-clock
- Review trigger: a release of `calendrier` contains the merged pull requests, or Clock must fit a board with less memory

## Context

Clock needs a date picker, and a French Republican date as an option. The library `calendrier` computes this date from astronomical equinoxes. Its last release needs the standard library and costs 17,148 bytes in Clock. Open upstream pull requests reduce this to 11,498 bytes, and add the conversion from a Gregorian day that Clock uses.

## Decision

- The date picker and the Republican date are part of Clock, not a separate application.
- The Cargo feature `republican_calendar` holds the library. It is on by default, and a small board can leave it out.
- Clock uses `calendrier` from a tag of a fork that merges the open upstream pull requests. The tag does not move. The crates.io release replaces it when it contains them.
- The picker is the Date tab. It uses four Rollers: day, month, decade and last digit of the year. They exist only while the tab is active.
- The date in the Clock tab does not open the Date tab. The guest interface can report the active tab, but a guest cannot select a tab without new firmware.
- Clock gives the local day to the library, so the date changes at local midnight.
- The names stay French. Clock removes the accents in the builds that are not French, because their fonts do not have all the letters.

## Impact on the design priorities

- RAM: the memory of the guest starts at 54,176 bytes, of which 9,360 bytes belong to the feature, only while Clock runs. The Rollers use host memory only while the Date tab is active.
- Flash memory: the module is 108,929 bytes, of which 12,203 bytes belong to the feature.
- CPU time: one conversion for each day while the date is on. While the Date tab is active, each refresh of the window reads its four Rollers.
- Security and stability: no new permission and no new host function. Old settings stay valid.
- Maintainability: one external library. Corrections go upstream.

## Alternatives that were rejected

- A separate application. It repeats the window, the settings and the time zone code for one line of text.
- A Calendar widget in the picker. The guest interface has no call for the pressed day, and a new call needs new firmware on each board.
- A table with one bit for each year in place of the equinoxes. It saves 2.7 KB, but Xila then has its own implementation of the calendar.
- Day names in the language of the build. Each language costs about 14 KB.

## Consequences

An older version of Clock does not accept settings that a newer version saved with the Republican date on. After two such records, no valid record is left: the older version shows the storage warning, starts without an alarm and saves nothing.
