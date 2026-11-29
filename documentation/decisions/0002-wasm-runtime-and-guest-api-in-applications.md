# 0002. Keep the Wasm runtime and the guest API in Applications

- Status: Accepted
- Date: 2026-10-27
- Source: Recorded (https://github.com/xila-project/applications/pull/2)

## Context

The Wasm host runtime and the guest API lived in Core as `xila-wasm`. Core must stay free of application code, and Platforms selects the host feature when it assembles a runtime, so the runtime belongs with the applications.

## Decision

The `xila-wasm` crate moves intact from Core into this repository, with the host executor, the guest API, the integration tests and the ABI translation test suite. The package name, the feature flags and the ABI stay the same. Guest applications depend on the workspace crate and disable default host features. Platforms links the host feature. The `documentation/decisions/` records of this repository now cover the runtime.

## Impact on the design priorities

- RAM: no runtime change; the move is a code-location change.
- Flash memory: no change.
- CPU time: no change.
- Security and stability: one crate identity in every lockfile; the move was coordinated with Core#551 and Platforms#2 so no duplicate `xila-wasm` exists.
- Maintainability: the runtime, the guest API and the bundled guests live in one repository, and Core keeps only the shared graphics call executor (recorded with Core).

## Alternatives that were rejected

- Keeping the runtime in Core: rejected because Core must not own application hosting, and Platforms would still select the feature.
- Splitting host and guest into two crates at the move: rejected; the move kept the package intact to avoid a second ABI change.

## Consequences

Changes to the host runtime or the guest API land in this repository. The ABI translation tests (`executables/wasm/tests/translation`, `memory_32` and `memory_64`) move with the crate and keep guarding the guest memory width contract.

## References

- https://github.com/xila-project/applications/pull/2
- https://github.com/xila-project/core/pull/551
- `executables/wasm/README.md`
- `AGENTS.md` (guest dependencies disable default host features)
