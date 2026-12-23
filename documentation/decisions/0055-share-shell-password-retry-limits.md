# 0055. Share the password retry limit between shells

- Status: Proposed
- Date: 2026-12-22
- Issue: [Applications #595](https://github.com/xila-project/applications/issues/595)

The command line login, graphical login and `sudo` use one retry limit in
`xila-shell-authentication`. Core still verifies the credentials. A registered
account has one count, indexed by its user identifier. For an unknown name,
the retry limit uses a fixed-size fingerprint and applies the same schedule.

The third failure prevents another password check for 30 seconds. Each
further failure doubles the delay, up to five minutes. A correct password
clears the failures. A check in progress holds its entry until it ends.
The login form asks the user to wait and continues to handle input.

The limit holds at most 16 entries. Finished checks without failures release
their entries. When a new attempt starts, it clears entries with ten minutes
of inactivity. When the table is full, an account without an entry waits for one to
become available. This preserves existing retry limits while bounding heap
use. No password is stored by the retry limit.

The Cortex-M size probe (`thumbv7em-none-eabihf`, Rust 1.100.0 and
Debian Clang 22.1.8, 2026-12-22) measured these changes in bytes:

| Probe | Flash | Static RAM |
| --- | ---: | ---: |
| Command line shell with default features | -3,216 | 0 |
| Graphical shell | +1,312 | +16 |

These probes link each shell separately. A device with both shells uses one
table. Each entry holds 40 bytes on the measured target, for up to 640 bytes
of retained heap before allocator overhead.

An independent limit in each shell would let the same user make more attempts
by switching interfaces. A uniform delay after every failure would also
delay a user who makes one mistake.

Password length has no minimum. A new password of fewer than 8 characters
gives a warning, and the shells and Settings accept it
([Applications #595](https://github.com/xila-project/applications/issues/595)).
A device without private data can use a short code. The library of this
decision holds that rule.
