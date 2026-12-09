# 0042. Select WebAssembly engines at registration

- Status: Accepted
- Date: 2026-12-09
- Source: [Applications issue 421](https://github.com/xila-project/applications/issues/421)
- Crate: xila-wasm
- Amends: [0040](0040-evaluate-wamr-classic-for-small-targets.md)

## Decision

Use an engine trait with asynchronous load, instantiate, call and resume
methods. Call each backend through static dispatch. An async trait object
would require an allocated future for each operation. The executable device
uses the existing Xila entry point ABI.
WAMR checks admission before it allocates a runtime. The prepared source
keeps the approved memory limit with the module bytes until load.

Compile the engines with additive Cargo features. Pass an engine value when
mounting the runner. It supplies settings such as the instruction limit and
the WAMR interpreter stack size. Exclusive features prevent a build with
`--all-features`. Cargo features can compile an engine, but cannot supply
the settings of a runner.

Share the stop checks, graphics waits, memory admission, clock conversion
and descriptor transfer. Each backend registers its imports and translates
its traps. Shared clock and vector operations use checked copy access to
guest memory. A native adapter can borrow memory for a synchronous transfer.
No memory view stays live across a wait.

Keep Wasmi as the browser engine. A future browser adapter can copy data to
and from JavaScript WebAssembly memory. See
[Applications issue 428](https://github.com/xila-project/applications/issues/428).
