# 0018. Apache-2.0 licence with the crate manifest as single source

- Status: Accepted
- Date: 2026-11-24
- Source: Recorded (https://github.com/xila-project/applications/issues/203, https://github.com/xila-project/applications/pull/206, https://github.com/xila-project/applications/issues/207, https://github.com/xila-project/applications/pull/208)
- Crates: all
- Review trigger: a crate needs a licence other than Apache-2.0, or the catalog stops reading the licence from the crate manifest

## Context

The LICENSE file of this repository is Apache-2.0. The Clock and Dashboard crates declared GPL-2.0-only, a value copied from the bootstrap commit `841d681` into the Clock crate and from there into Dashboard in pull request #200, and never chosen. The decision of 2026-11-24 in issue applications#203 records that the project maintainer is the only author of both applications, so the licence change needs no other consent. The package catalog also needed one machine-readable place to read the licence from.

## Decision

- Every application uses Apache-2.0, like the repository LICENSE (applications#206).
- The `license` field of the crate manifest is the single source of truth. The root `Cargo.toml` declares `license = "Apache-2.0"` in `[workspace.package]`, and every crate sets `license.workspace = true` (applications#208).
- `tools/validate_manifests.py` reads the crate licence, resolves the workspace inheritance, and fails when the catalog `license` differs from it (applications#207, applications#208).

## Impact on the design priorities

- RAM: no runtime cost.
- Flash memory: no runtime cost.
- CPU time: no runtime cost.
- Security and stability: one licence across the project removes the GPL and Apache conflict that would block redistribution of the packaged applications.
- Maintainability: the manifest is the single source; the catalog and the packages cannot drift from it.

## Alternatives that were rejected

- Keeping GPL-2.0-only for Clock and Dashboard: rejected because the value was accidental and conflicts with the repository licence.
- Reading the licence from the LICENSE file or a constant in the validator: rejected because the crate manifest is machine-readable and already validated.

## Consequences

- New crates inherit the workspace licence field.
- The catalog validator rejects a mismatch between the catalog licence and the crate licence.

## References

- [applications#203](https://github.com/xila-project/applications/issues/203)
- [applications#206](https://github.com/xila-project/applications/pull/206)
- [applications#207](https://github.com/xila-project/applications/issues/207)
- [applications#208](https://github.com/xila-project/applications/pull/208)
- `Cargo.toml` (`[workspace.package]`)
- `tools/validate_manifests.py`
