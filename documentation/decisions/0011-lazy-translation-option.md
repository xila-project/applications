# 0011. Offer lazy translation with free translation fuel

- Status: Accepted
- Date: 2026-11-22
- Source: Recorded (https://github.com/xila-project/applications/pull/173)

## Context

Eager translation compiles every guest function at load, so the launch peak includes all translated code even for functions the guest never calls. Wasmi 2.0 charges lazy translation to the running guest's fuel, and running out of fuel while translating a callee is a plain error, not a resumable pause (upstream wasmi#2055), which made lazy translation unsafe to enable by default.

## Decision

The runner gains a `--translation eager|lazy` option; `eager` stays the default. `lazy` uses Wasmi's `CompilationMode::LazyTranslation`: each function translates at its first call, and validation stays eager, so a module is still accepted or refused as a whole before instantiation. The engine sets the translation and validation fuel costs to zero (`CustomFuelCosts`), because fuel here only sets the length of a scheduling slice, not a budget, and translation is bounded by the module size and runs once per function. A `lazy_translation` Cargo feature makes lazy the default for a target that opts in from Platforms; the flag still overrides it.

## Impact on the design priorities

- RAM: measured on the real bundled guests: the code-heavy scenario drops 49 percent peak and 56 percent resident heap with lazy translation; calculator peak drops 52 percent and resident 67 percent. Load time on the host debug build drops from 147 ms to 14 ms for calculator.
- Flash memory: no change; the translated code is identical once resident.
- CPU time: the cost moves to a one-time pause on each first call, about one tenth of the eager load time spread over the functions that run. Not measured on device.
- Security and stability: validation stays eager, and the zero translation fuel cost removes the unrecoverable out-of-fuel translation error; a test restores Wasmi's default costs and shows the failure, so the workaround is guarded.
- Maintainability: one option and one feature; the default stays eager until a target measures the gain on hardware.

## Alternatives that were rejected

- Enabling lazy translation with Wasmi's default fuel costs: rejected; a slice can end inside a callee translation and the guest cannot resume.
- Streaming translation from the file: not available in Wasmi 2.0 (see record 0010).

## Consequences

Targets with tight launch memory, such as the Nano, can opt into the `lazy_translation` feature after measuring on hardware. The steady-state execution is identical to eager translation.

## References

- https://github.com/xila-project/applications/pull/173
- `executables/wasm/src/host/engine.rs` (`CustomFuelCosts`)
- `executables/wasm/tests/run.rs` (`lazy_translation_of_a_large_callee_survives_small_slices`)
- `executables/wasm/tests/translation_real_guests.rs`
