# 0020. Size the linked hexdump stack from measurements

- Status: Accepted
- Date: 2026-11-29
- Source: Recorded (https://github.com/xila-project/applications/issues/258)
- Crates: xila-hexdump
- Review trigger: a measured peak stack use of the linked hexdump passes 11 KiB on a 32-bit target, or a Core or SDK revision changes the C library call depth

## Context

`xila-hexdump` reserves a 16 KiB stack for the linked program on embedded targets. The reservation comes from the heap while the program runs, so a smaller stack frees RAM for every other feature. RAM is the first design priority: Xila runs on devices with 256 KB of RAM. Core's `linked-stack-high-water-mark` feature (core#957) paints the coroutine stack and logs the peak use when the program returns, which turns the reservation into a measurement.

## Decision

Set the embedded `STACK_SIZE` of `xila-hexdump` to the largest measured peak plus a 2 KiB margin, rounded up to a whole KiB: 12 KiB. Record the measurements and the margin in the comment next to the constant. Platforms' ESP32-S3 QEMU emulator smoke test runs a worst-case hexdump battery with the measurement feature enabled and fails when a logged peak crosses this size. The host build keeps a 64 KiB stack because development machines have no RAM budget.

## Impact on the design priorities

- RAM: the stack allocation drops from 16,448 B to 12,352 B (size plus the 64-byte guard), saving 4,096 B per running hexdump. Measured peak on the ESP32-S3 QEMU board in a release-embedded build: 9,648 B for every input path tried (all `-c` widths up to 64, `-s` and `-n`, several files, a 64 KiB file, `-r` with one long line and with 2,048 lines, and open errors), and 5,232 B on the usage-error paths. The first measurement of 2026-11-29 in issue applications#258 ran `hexdump -c 5` on a 5-byte file in a release-embedded build with the debug log enabled: 9,648 of 16,384 B, 58.9 percent. On the x86-64 host the peak is 11,480 B in a release build and 19,992 B in a debug build. The margin over the embedded peak is 2,640 B, about 27 percent.
- Flash memory: no change. The measurement feature stays opt-in, so production firmware keeps the smaller code.
- CPU time: no change in production. The smoke test pays the measurement only in the emulator build.
- Security and stability: the 64-byte painted guard below the stack still catches an overflow as a crash, and the smoke test fails before that when a peak crosses 12 KiB. The margin covers the estimate's blind spot (bytes that still match the paint pattern), C library frame changes with the SDK revision, and targets that were not measured (ARM Cortex-M, RISC-V).
- Maintainability: one constant in one crate, with the measurements in its comment and the check in Platforms' smoke test.

## Alternatives that were rejected

- Keeping 16 KiB: rejected. The measured peak never passed 9,648 B on the ESP32-S3, so 4 KiB per run was unused.
- 11 KiB (peak rounded up to a whole KiB without the margin): rejected. It leaves only 1,352 B, about 14 percent, which does not cover the paint blind spot plus a libc change.
- 8 KiB like the Nano 33 BLE native ELF handler: rejected. The measured peak is 9,648 B, so the program would overflow.

## Consequences

A change that deepens the hexdump call chain (a new SDK stub, a larger picolibc frame) must re-measure on the ESP32-S3 QEMU board and update the constant and this record, or the emulator smoke test fails. Other 32-bit targets were not measured; if one overflows, measure it and raise the constant or set a per-target size.

## References

- [applications#258](https://github.com/xila-project/applications/issues/258)
- [core#957](https://github.com/xila-project/core/pull/957)
- `executables/hexdump/src/lib.rs`
- Platforms `tools/dev/espressif_smoke.py` (emulator smoke test)
