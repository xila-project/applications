# 0036. Select WebAssembly translation at build time

- Status: Accepted
- Date: 2026-12-08
- Source: Recorded ([Issue 397](https://github.com/xila-project/applications/issues/397))
- Crates: xila-wasm
- Review trigger: Wasmi supports linking one translation mode, or first-call latency is measured on hardware

## Context

The runner allows the caller to choose when Wasmi translates guest functions.
Espressif firmware already defaults to lazy translation because it reduces
the heap peak at module load. Wasmi includes the validation and translation
paths for both modes even when the host only requests one.

## Decision

The host selects lazy translation when the build enables `lazy_translation`
and eager translation otherwise. Remove the runner's `--translation` option.
The host validates every function before instantiation in both modes. It
charges no fuel for translation or validation, as specified in record 0011.

## Impact on the design priorities

- RAM: lazy translation lowers peak load heap by 60.8 percent for Calculator and 27.0 percent for Digits on the desktop.
- Flash memory: both validated translator paths are still present with the current Wasmi dependency. A local Wasmi prototype removes the unused path and saves 43,976 bytes on the classic WT32-SC01.
- CPU time: lazy translation moves translation work to the first call of each function.
- Security and stability: the host still validates the entire module before instantiation. The lazy build runs the low-fuel regression test.
- Maintainability: the Cargo feature is the only mode selector.

## Alternatives

Keeping the runner option allows both modes in one build. The selected mode
must be fixed before linking to remove the other translator.

## Consequences

To change the mode, rebuild the host with the desired feature selection.
Removing the unused validated translator requires support from Wasmi.
[Wasmi issue 2147](https://github.com/wasmi-labs/wasmi/issues/2147) tracks that support.
