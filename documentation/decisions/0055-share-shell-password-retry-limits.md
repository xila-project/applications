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
of inactivity. When the table is full, the entry of the unknown name with the
oldest failure gives way. Such a name has no password to find. If it kept its
entry, 16 invented names could refuse the login of each account for ten minutes,
again and again. The entry of a registered account never gives way, because that
would clear its count. This can show that a name is registered, but the result of
a login already shows that. If 16 registered accounts have failures, another account
waits for an entry. No password is stored by the retry limit.

No account is locked permanently: the longest delay is five minutes. A person who
makes a wrong attempt after each delay can still keep one account in this delay.

A restart clears the counts. To keep them, each failure would need a write to the
flash memory before the check, and a person without a password could wear the
memory. So a person who can restart the device gets three attempts for each start.

The Cortex-M size probe (`thumbv7em-none-eabihf`, Rust 1.100.0 and
Debian Clang 22.1.8, 2026-12-22) measured these changes in bytes:

| Probe | Flash | Static RAM |
| --- | ---: | ---: |
| Command line shell with default features | -3,216 | 0 |
| Graphical shell | +1,312 | +16 |

These probes link each shell separately. A device with both shells uses one
table. Each entry holds 16 bytes (checked at compile time), for up to 256 bytes
of retained heap before allocator overhead. Without a failure, the table uses no
heap.

An independent limit in each shell would let the same user make more attempts
by switching interfaces. A uniform delay after every failure would also
delay a user who makes one mistake.

Password length has no minimum. A new password of fewer than 8 characters
gives a warning, and the shells and Settings accept it
([Applications #595](https://github.com/xila-project/applications/issues/595)).
A device without private data can use a short code. The library of this
decision holds that rule.
