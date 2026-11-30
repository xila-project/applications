# 0006. Resolve packages from several configured repositories

- Status: Accepted
- Date: 2026-11-04
- Source: Recorded (https://github.com/xila-project/applications/pull/49, https://github.com/xila-project/applications/pull/166)
- Crates: xila-package-application
- Review trigger: the trust model recorded in the workspace repository changes, or a device without persisted root versions appears

## Context

A device may want packages from more than one registry, for example the official `xila` repository and a community one. A single trusted developer key cannot express that. The transport (HTTPS to a static host) does not authenticate the server by itself. Repository metadata is served from static hosts such as `registry.xila.dev`, which returned a 696-byte response head in the test. The package installer originally failed to follow a GitHub release redirect because its 5,558-byte response head exceeded the device client's 2 KiB buffer. Platforms raised the buffer to 8 KiB ([platforms#49](https://github.com/xila-project/platforms/pull/49)).

## Decision

The installer keeps several configured repositories, each with its own pinned root key, stored in `/configuration/system/packages/repositories/<name>.json`. `package repository add <name> <url>` takes the root key out of band with `--root-key`. Or it shows the fetched root key and its fingerprint and asks for confirmation on first use. The first root and index are verified before anything is saved. `package install <name>[@version]` synchronizes each repository (root version and index version must not go backward). It lists candidates newest first. It keeps the first entry that matches the device target and the running Xila version. It verifies the entry signature and the developer key it authorizes. It streams the pinned archive to a private file with exact size and SHA-256 checks. Then it installs through the quarantine verifier (record 0004). A name found in several repositories is an error that asks for `--repository`. The origin is recorded in `/configuration/system/packages/installed/<name>.json`. Upgrades only come from that repository. `package install <path.xpk>` now requires the archive to be pinned by a registry entry of the same name and version (SHA-256 and size). Only metadata is fetched. `--public-key` remains for offline sideloading and `--allow-untrusted` remains an explicit override. The key hierarchy itself (root key, repository key, developer key) is the two-key trust model recorded in the workspace repository.

## Impact on the design priorities

- RAM: one entry at a time is held. The signed index is streamed, not catalogued.
- Flash memory: no extra resident code. The trust checks reuse package_manager's `no_std` module.
- CPU time: one index synchronization per install command. Not measured on hardware.
- Security and stability: rollback protection through persisted root and index versions. First-use fingerprint confirmation because the transport does not authenticate the server. Exact archive pinning.
- Maintainability: repository handling reuses package_manager's trust and registry code. This repository parses no registry layout itself.

## Alternatives that were rejected

- One global trusted developer key (`trusted.pub`): rejected because it made every publisher mutually trusted. It could not express per-registry roots.
- Trusting the server over HTTPS without a pinned key: rejected. The fingerprint is what the user compares.

## Consequences

Already installed packages are refused until upgrades arrive (record 0012). Platforms seeds the official repository so official packages need no trust prompt.

## References

- [applications#49](https://github.com/xila-project/applications/pull/49)
- [applications#166](https://github.com/xila-project/applications/pull/166)
- [platforms#49](https://github.com/xila-project/platforms/pull/49)
- `executables/package/README.md`
- `executables/package/src/repository.rs`
