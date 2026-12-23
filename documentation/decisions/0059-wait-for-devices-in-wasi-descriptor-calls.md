# 0059. Wait for devices in WASI descriptor calls

- Status: Proposed
- Date: 2026-12-23
- Source: Recorded ([Applications issue 526](https://github.com/xila-project/applications/issues/526))
- Crates: xila-wasm
- Amends: [0044](0044-engine-neutral-wasi-host.md)
- Review trigger: a guest needs a waiting transfer larger than 256 bytes for its throughput, or a guest must wait for a device in its start function on WAMR.

## Context

`fd_read`, `fd_write` and `fd_control` asked the device one time. A device that needed time returned `EAGAIN`, also for a descriptor without the `NONBLOCK` flag. A guest then had to repeat the call in a loop.

## Decision

1. The first attempt stays synchronous and uses the guest memory directly. A call that does not wait has the same cost as before.
2. When the device answers `WouldBlock`, no byte moved and the descriptor has no `NONBLOCK` flag, the host suspends the guest as for a path call. A stop of the guest ends the wait.
3. The operation owns the open file and host copies of the payloads. It takes the descriptor out of the table of the process, and its completion puts the descriptor back with the same number, kind and rights, also after an error. No reference to guest memory exists during the wait. The completion checks the guest addresses again.
4. A transfer that waits uses the first vector that is not empty and at most 256 bytes. The guest receives a short count, as Preview 1 permits.
5. A descriptor with `NONBLOCK` keeps the single attempt and returns `EAGAIN`.
6. When the engine cannot suspend the guest, the call keeps the single attempt and returns `EAGAIN`. This is the case for the start function on WAMR, which runs during the instantiation. Wasmi runs the start function as a call that can wait.

## Impact on the design priorities

- RAM: one heap allocation during the wait, with the file and two payloads of 256 bytes. No static data.
- CPU time: a guest that waits for a device does not poll.
- Security and stability: the checks of rights, access mode and guest addresses run before the wait. The address checks run again after it.

## Alternatives that were rejected

- Keep the wait on the guest buffer without a copy. The guest memory can move while the call waits.
- Duplicate the open file for the wait. The duplicate needs its own error paths, and the guest cannot use the descriptor during the wait.

## Consequences

- A read of an empty standard input waits. A guest that needs `EAGAIN` must set `NONBLOCK`.
- A driver that reports contention as an error, such as the audio mixer, still returns `EAGAIN` after the wait starts.
- On WAMR, the start function receives `EAGAIN` from a device that is not ready, as before this decision. The other WASI calls that must wait there still trap: they have no result for this case.
- `fd_sync`, `fd_pread` and `fd_pwrite` keep the single attempt.

## References

- [Issue 526](https://github.com/xila-project/applications/issues/526)
- [Issue 507](https://github.com/xila-project/applications/issues/507)
- [0046. Resume a waiting WAMR import with its result](0046-resume-wamr-imports-with-their-result.md)
