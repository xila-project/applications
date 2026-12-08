# 0011. Offer lazy translation with free translation fuel

- Status: Accepted (mode selection superseded by 0036)
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/pull/173)
- Crates: xila-wasm
- Review trigger: Wasmi fixes the out-of-fuel lazy translation error (wasmi#2055), or first-call latency is measured on hardware

## Context

Eager translation compiles every guest function at load. So the launch peak includes all translated code even for functions the guest never calls. Wasmi 2.0 charges lazy translation to the running guest's fuel. Running out of fuel while translating a callee is a plain error, not a resumable pause (upstream wasmi#2055, open; wasmi#2032 was closed in its favor). That made lazy translation unsafe to enable by default.

## Decision

The runner gains a `--translation eager|lazy` option. `eager` stays the default. `lazy` uses Wasmi's `CompilationMode::LazyTranslation`. Each function translates at its first call. Validation stays eager, so a module is still accepted or refused as a whole before instantiation. The engine sets the translation and validation fuel costs to zero (`CustomFuelCosts`). Fuel here only sets the length of a scheduling slice, not a budget. Translation is bounded by the module size and runs once per function. A `lazy_translation` Cargo feature makes lazy the default for a target that opts in from Platforms. The flag still overrides it.

## Impact on the design priorities

- RAM: measured on the real bundled guests. The code-heavy scenario drops 49 percent peak and 56 percent resident heap with lazy translation. Calculator peak drops 52 percent and resident 67 percent. Load time on the host debug build drops from 147 ms to 14 ms for calculator.
- Flash memory: no change. The translated code is identical once resident.
- CPU time: the cost moves to a one-time pause on each first call. It is about one tenth of the eager load time spread over the functions that run. Pull request #173 records two gaps in the measurements: performance on the Nano and per-function first-call latency.
- Security and stability: validation stays eager. The zero translation fuel cost removes the unrecoverable out-of-fuel translation error. A test restores Wasmi's default costs and shows the failure, so the workaround is guarded.
- Maintainability: one option and one feature. The default stays eager until a target measures the gain on hardware.

## Alternatives that were rejected

- Enabling lazy translation with Wasmi's default fuel costs: rejected. A slice can end inside a callee translation and the guest cannot resume.
- Streaming translation from the file: not available in Wasmi 2.0 (see record 0010).

## Consequences

The Platforms follow-up is to enable `lazy_translation` for the Nano after measuring on that board ([applications#173](https://github.com/xila-project/applications/pull/173)). The steady-state execution is identical to eager translation.

## References

- [applications#173](https://github.com/xila-project/applications/pull/173)
- `executables/wasm/src/host/engine.rs` (`CustomFuelCosts`)
- `executables/wasm/tests/run.rs` (`lazy_translation_of_a_large_callee_survives_small_slices`)
- `executables/wasm/tests/translation_real_guests.rs`
