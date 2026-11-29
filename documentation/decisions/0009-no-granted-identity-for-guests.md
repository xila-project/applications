# 0009. Never start a guest with a granted identity

- Status: Accepted
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/pull/174, `executables/wasm/README.md` section "Guests and `sudo`")

## Context

The Shell's `sudo` launches a command with another identity. A Wasm guest is untrusted code, so a guest must never run with an identity granted by `sudo`, even when the runner itself is the sudo command or a native wrapper starts the runner.

## Decision

`sudo` launches its command with `Launch::with_identity`, and Core marks that task and every task it starts as running with a granted identity; nothing clears the mark. The Wasm runtime refuses to start a guest in a marked task, or in one whose mark cannot be read, and exits with status 1. This covers `sudo wasm GUEST` and any native program run by `sudo` that starts the runner.

## Impact on the design priorities

- RAM: one task flag; no extra guest state.
- Flash memory: a few instructions in the runner.
- CPU time: one mark check at guest start.
- Security and stability: the refusal covers wrappers and descendants, and does not depend on an environment variable that a wrapper could strip.
- Maintainability: the rule lives in one place, the runner's entry point, which is the only way guests start.

## Alternatives that were rejected

- Reading `Sudo_user` from the environment: rejected because a wrapper can give the runner an environment without it.
- Refusing only the direct `sudo wasm` command: rejected because a native wrapper could start the runner instead.

## Consequences

Guests always run with the caller's normal, unprivileged identity. The host tests in `executables/wasm/tests/sudo.rs` cover the direct, wrapped and `-u USER` cases.

## References

- https://github.com/xila-project/applications/pull/174
- `executables/wasm/README.md` section "Guests and `sudo`"
- `executables/wasm/tests/sudo.rs`
