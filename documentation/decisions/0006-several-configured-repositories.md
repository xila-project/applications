# 0006. Resolve packages from several configured repositories

- Status: Accepted
- Date: 2026-11-04
- Source: Recorded (https://github.com/xila-project/applications/pull/49, https://github.com/xila-project/applications/pull/166)

## Context

A device may want packages from more than one registry, for example the official `xila` repository and a community one. A single trusted developer key cannot express that, and the transport (HTTPS to a static host) does not authenticate the server by itself.

## Decision

The installer keeps several configured repositories, each with its own pinned root key, stored in `/configuration/system/packages/repositories/<name>.json`. `package repository add <name> <url>` takes the root key out of band with `--root-key`, or shows the fetched root key and its fingerprint and asks for confirmation on first use. The first root and index are verified before anything is saved. `package install <name>[@version]` synchronizes each repository (root version and index version must not go backward), lists candidates newest first, keeps the first entry that matches the device target and the running Xila version, verifies the entry signature and the developer key it authorizes, streams the pinned archive to a private file with exact size and SHA-256 checks, and installs it through the quarantine verifier (record 0004). A name found in several repositories is an error that asks for `--repository`. The origin is recorded in `/configuration/system/packages/installed/<name>.json`, and upgrades only come from that repository. `package install <path.xpk>` now requires the archive to be pinned by a registry entry of the same name and version (SHA-256 and size); only metadata is fetched. `--public-key` remains for offline sideloading and `--allow-untrusted` remains an explicit override. The key hierarchy itself (root key, repository key, developer key) is the two-key trust model recorded in the workspace repository.

## Impact on the design priorities

- RAM: one entry at a time is held; the signed index is streamed, not catalogued.
- Flash memory: no extra resident code; the trust checks reuse package_manager's `no_std` module.
- CPU time: one index synchronization per install command; not measured on hardware.
- Security and stability: rollback protection through persisted root and index versions, first-use fingerprint confirmation because the transport does not authenticate the server, and exact archive pinning.
- Maintainability: repository handling reuses package_manager's trust and registry code; this repository parses no registry layout itself.

## Alternatives that were rejected

- One global trusted developer key (`trusted.pub`): rejected because it made every publisher mutually trusted and could not express per-registry roots.
- Trusting the server over HTTPS without a pinned key: rejected; the fingerprint is what the user compares.

## Consequences

Already installed packages are refused until upgrades arrive (record 0012). Platforms seeds the official repository so official packages need no trust prompt.

## References

- https://github.com/xila-project/applications/pull/49
- https://github.com/xila-project/applications/pull/166
- `executables/package/README.md`
- `executables/package/src/repository.rs`
