# 0045. Charge lazy translation to the guest fuel

- Status: Accepted
- Date: 2026-12-12
- Source: Recorded (https://github.com/xila-project/applications/issues/29)
- Crates: xila-wasm
- Review trigger: Wasmi makes the entry call of a resumable function pausable, or first-call latency is measured on hardware

## Context

Record 0011 (2026-11-22, [applications#173](https://github.com/xila-project/applications/pull/173)) set the translation and validation fuel costs to zero and measured lazy translation reducing the code-heavy scenario by 49 percent peak and 56 percent resident heap, calculator by 52 percent peak and 67 percent resident heap, and calculator host debug load time from 147 ms to 14 ms. Wasmi 2.0.2 returned a fatal error when a fuel slice ended inside the lazy translation of a callee, so the guest could not resume.

Wasmi 2.0.6 fixes this (wasmi-labs/wasmi#2156). A call that runs out of fuel while Wasmi translates its callee is now resumable. The resumable call handle reports the fuel that the translation requires.

Wasmi 2.0.6 does not cover the entry function. A resumable call translates its entry function before the guest starts. If the slice ends there, `call_resumable` returns a plain `ResumableOutOfFuel` error without a handle. The error does not give the required fuel to the embedder.

## Decision

The engine uses Wasmi's default fuel costs again. Lazy translation is charged to the guest like any other work. Validation of the whole module runs when the module is loaded, before the guest runs.

The executor resumes a paused call with at least the fuel that the call requires, as it already did for bulk operations. `execution::start_call` handles the entry function: it starts the call again with a doubled slice until the translation fits. Nothing of the guest has run when the error occurs, so the second start is safe. The doubling is bounded by the size of the entry function. The first slice of the guest can be up to the required fuel longer than the instruction limit.

`--translation eager` stays the default. The `lazy_translation` Cargo feature and the flag keep their meaning. Wasmi 2.0.6 is the minimum version, in `xila-wasm` and in the standalone translation tests.

## Impact on the design priorities

- RAM: no change from the decision. Lazy translation still lowers the load peak of the seeded guests by 37 to 46 percent (table below).
- Flash memory: 4,956 bytes smaller on `thumbv7em-none-eabihf`. 4,760 bytes come from Wasmi 2.0.6. The change of the fuel costs and the retry loop give 196 bytes (table below).
- CPU time: the guest pays fuel for translation, so a slice that includes a first call is shorter by that fuel. The slice length only schedules the executor. Translation cost is unchanged.
- Security and stability: a guest cannot make the engine fail by running out of fuel during translation. The test `lazy_translation_of_a_large_callee_survives_small_slices` fails with Wasmi 2.0.2 and passes with 2.0.6. The test `lazy_translation_of_a_large_entry_function_survives_small_slices` covers the retry of the entry call. Both run with slices of 1, 10 and 100,000 instructions.
- Maintainability: the host no longer sets a fuel cost table, and the comments no longer describe a workaround. The retry loop is one `match`. It depends on the hidden `ErrorKind::ResumableOutOfFuel` variant, because Wasmi gives no public way to read the required fuel from the error.

### Measurements

Measured on 2026-12-12 on one x86-64 Linux machine, Rust 1.100.0.

Flash: a probe links Wasmi (features `validate`, `auto-dispatch`, `prefer-btree-collections`, `extra-checks`) with lazy translation. It loads a module, instantiates it and runs the call loop of the host. Target `thumbv7em-none-eabihf`, `opt-level = "z"`, fat link-time optimization, `panic = "abort"`. Text size from `size`:

| Build | Text bytes |
|---|---:|
| Wasmi 2.0.2, zero costs, plain start (before) | 390,014 |
| Wasmi 2.0.6, zero costs, plain start | 385,254 |
| Wasmi 2.0.6, default costs, retry loop (after) | 385,058 |

RAM: a 32-bit probe (`i686-unknown-linux-gnu`, tracking allocator) builds the module from its bytes, as `translation_real_guests.rs` does on the host. Guests are the seeded applications, built with the `release-wasm` profile and no `wasm-opt`, so the absolute sizes are larger than in the shipped bundles. Peak heap during the build, in bytes:

| Guest | Eager, 2.0.2 | Eager, 2.0.6 | Lazy, 2.0.2 | Lazy, 2.0.6 | Lazy against eager, 2.0.6 |
|---|---:|---:|---:|---:|---:|
| calculator | 529,364 | 525,732 | 309,721 | 309,085 | -41 % |
| clock | 574,984 | 571,076 | 347,314 | 346,646 | -39 % |
| text_editor | 395,267 | 391,903 | 236,831 | 236,259 | -40 % |
| pixel_painter | 374,843 | 371,951 | 200,238 | 199,722 | -46 % |
| tile_merge | 278,230 | 275,754 | 174,927 | 174,403 | -37 % |
| serpent | 391,179 | 388,039 | 238,623 | 237,963 | -39 % |
| synth | 311,058 | 308,554 | 178,303 | 177,755 | -42 % |

The fuel costs do not change the heap, so the run phase is not measured again.

## Alternatives that were rejected

- Keep the zero costs: rejected. It keeps a workaround for a fixed bug and makes the slice an unreliable measure of work.
- Read the required fuel from the error text: rejected. The text is not an interface.
- Raise the slice to a fixed large value for the first call: rejected. It would let a guest run a long first slice.
- Make lazy translation the default: not part of this record. The first-call latency on hardware is still not measured. Platforms already enables `lazy_translation` for the Espressif boards.

## Consequences

Record 0011 is superseded. `run_with_arguments` requires `Parameters: Clone`, so the entry call can start again. Platforms relocks Wasmi when it updates the Applications revision.

## References

- [applications#29](https://github.com/xila-project/applications/issues/29)
- [wasmi-labs/wasmi#2156](https://github.com/wasmi-labs/wasmi/pull/2156)
- `executables/wasm/src/host/execution.rs` (`start_call`, `resume_call`)
- `executables/wasm/tests/run.rs`
