# 0024. Draw processor history from byte samples

- Status: Accepted
- Date: 2026-12-02
- Crate: `xila-activity`
- Review trigger: LVGL can draw a chart series from byte samples.

## Context

Activity needs to show executor load over time. Devices with little memory need
a limit on the amount of history the application keeps.

## Decision

Use the memory chart's LVGL grid and line style. Draw the processor lines
directly from fixed rings of 60 bytes. Each byte holds a whole percentage or
marks a missing load. The chart keeps up to four live series and frees each ring
when its executor disappears. The labels show every executor.

Native LVGL chart series hold a 32-bit integer for each point. Drawing from the
rings avoids a second copy of the history and keeps the storage for each set of
60 samples at 60 bytes.
