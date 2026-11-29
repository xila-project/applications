# 0021. Make the Settings Network tab optional

- Status: Accepted
- Date: 2026-11-29
- Source: Recorded (https://github.com/xila-project/applications/issues/276)
- Crates: `xila-settings`
- Review trigger: a board without the Network tab gains a network interface

## Context

The classic WT32-SC01 firmware includes the Settings Network tab. The
firmware does not provide a network interface.

## Decision

Put the Network tab behind the `network-settings` Cargo feature. Keep the
feature on by default for existing consumers. A board can disable the
default features and select the features it needs.

## Impact on the design priorities

When the feature is off, Settings allocates no Network tab widgets and
does not poll network interfaces. The tab code and data are absent from
the firmware. The other tabs keep their existing behavior.

## Alternatives that were rejected

Hide the tab when there is no interface. This would still include the tab
code and data in flash.

## Consequences

A board with a network interface must enable `network-settings` if it
disables the Settings default features.

## References

- https://github.com/xila-project/applications/issues/276
- https://github.com/xila-project/workspace/issues/32
