# 0004. Install packages with a native command-line installer that quarantines and verifies at install time

- Status: Accepted
- Date: 2026-11-02
- Source: Recorded (https://github.com/xila-project/applications/pull/34, https://github.com/xila-project/applications/issues/18, `executables/package/README.md`)
- Crates: xila-package-application
- Review trigger: a graphical installer or load-time verification is proposed, or install time is measured too high on a constrained target

## Context

Devices need to install `.xpk` packages without a host. A graphical installer or a daemon would cost RAM and attack surface on 256 KB devices. Verification at every launch would also cost CPU time on each start.

## Decision

The on-device installer is one native Xila executable, `executables/package`, registered as the `package` command. A platform may also mount the same executable as `pkg`; it is not a second program. That single front end is a recorded decision of 2026-11-22 in issue applications#18: `pkg` is only a mount name for the same executable, never a second implementation. It parses arguments with `getargs-derive`. It is command-line only: no graphical interface, no host file system access, no daemon. Installation reads the archive in 512-byte blocks through the Xila virtual file system. It verifies the manifest signature and every file SHA-256 (package_manager records 0004 and 0005 of that repository). It extracts into a private quarantine directory `/applications/bundles/.incoming-*`. Only after the full archive passes does the installer rename the directory to `/applications/bundles/<package-id>/` and seal it read-only. An existing installed package is never overwritten. Even with `--allow-untrusted`, invalid TAR structure or hash mismatches always fail. No signature check runs at launch. The operating system protects installed bundles from unprivileged writes. Installation is root-only: no privilege elevation for the default administrator user. The package directories stay root-only.

## Registry verification of local archives

[Applications issue 477](https://github.com/xila-project/applications/issues/477) records the change to registry-backed installation from a local path. The installer reads the manifest to find the registry entry. During extraction, it hashes and counts each archive block. Before sealing or activating the bundle, it checks the complete archive against the SHA-256 and size in the signed entry. The manifest signature and file hashes are still checked during extraction. The installer uses the existing TAR block for the archive digest and does not allocate another buffer.

[Applications issue 495](https://github.com/xila-project/applications/issues/495) extends this to every installation. The installer hashes the blocks that it extracts, and the origin records that digest. It does not read an archive only to compute a digest. A downloaded archive has the same check against its entry as a local one. The download also keeps its own digest check, so that the TAR parser never reads a download that differs from its entry. The cost is one more SHA-256 pass over each downloaded archive.

## Developer key continuity

[Applications issue 500](https://github.com/xila-project/applications/issues/500) makes the origin of a `--public-key` installation pin that key. A later local upgrade needs the same key, or one rotation record that the previous key signed (`--rotation PATH`). `xila_package_manager::installation` makes this check, as for a registry package. So `--allow-untrusted` cannot upgrade a pinned package. `package remove` then `package install` is the explicit way to discard the pin. A repeatable option was measured at 608 more bytes of flash (thumbv7em installer probe), so one upgrade accepts one record. The key file has no generation, so the installer records a first developer key as generation 1.

## Impact on the design priorities

- RAM: streaming verification keeps one 512-byte block and the bounded manifest in memory, not the archive.
- Flash memory: no installer daemon and no second verifier process.
- CPU time: verification runs once at installation, not at every launch. Not measured on hardware.
- Security and stability: quarantine plus rename only after full verification means a failed install never leaves runnable content. `--allow-untrusted` still enforces structure and hashes.
- Maintainability: the installer is a thin front end over package_manager's verification. It duplicates no parsing or cryptography.

## Alternatives that were rejected

- A graphical installer or a long-lived package daemon: rejected. Both add permanent RAM and attack surface on small devices.
- Verifying at every launch: rejected. Install-time verification plus sealed read-only bundles gives the same guarantee for less CPU time.
- Trusting a single developer key file `trusted.pub` by default: replaced by repository root keys (record 0006). `--public-key` stays for offline sideloading and never imports the key into system trust.

## Consequences

The installer needs no launcher registration. The Shell discovers the bundle shortcut (record 0003). Updates, removal and crash recovery came later (record 0012). The key hierarchy that decides which keys a device trusts is the two-key trust model recorded in the workspace repository.

## References

- [applications#34](https://github.com/xila-project/applications/pull/34)
- [applications#18](https://github.com/xila-project/applications/issues/18)
- `executables/package/README.md`
- `executables/package/src/`
