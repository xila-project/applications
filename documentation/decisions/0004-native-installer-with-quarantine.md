# 0004. Install packages with a native command-line installer that quarantines and verifies at install time

- Status: Accepted
- Date: 2026-11-02
- Source: Recorded (https://github.com/xila-project/applications/pull/34, https://github.com/xila-project/applications/issues/18, `executables/package/README.md`)

## Context

Devices need to install `.xpk` packages without a host. A graphical installer or a daemon would cost RAM and attack surface on 256 KB devices. Verification at every launch would also cost CPU time on each start.

## Decision

The on-device installer is one native Xila executable, `executables/package`, registered as the `package` command (a platform may also mount the same executable as `pkg`; it is not a second program). It parses arguments with `getargs-derive`. It is command-line only: no graphical interface, no host file system access, no daemon. Installation reads the archive in 512-byte blocks through the Xila virtual file system, verifies the manifest signature and every file SHA-256 (package_manager records 0004 and 0005 of that repository), and extracts into a private quarantine directory `/applications/bundles/.incoming-*`. Only after the full archive passes does the installer rename the directory to `/applications/bundles/<package-id>/` and seal it read-only. An existing installed package is never overwritten. Even with `--allow-untrusted`, invalid TAR structure or hash mismatches always fail. No signature check runs at launch; the operating system protects installed bundles from unprivileged writes. Installation is root-only: no privilege elevation for the default administrator user, and the package directories stay root-only.

## Impact on the design priorities

- RAM: streaming verification keeps one 512-byte block and the bounded manifest in memory, not the archive.
- Flash memory: no installer daemon and no second verifier process.
- CPU time: verification runs once at installation, not at every launch; not measured on hardware.
- Security and stability: quarantine plus rename only after full verification means a failed install never leaves runnable content; `--allow-untrusted` still enforces structure and hashes.
- Maintainability: the installer is a thin front end over package_manager's verification; it duplicates no parsing or cryptography.

## Alternatives that were rejected

- A graphical installer or a long-lived package daemon: rejected; both add permanent RAM and attack surface on small devices.
- Verifying at every launch: rejected; install-time verification plus sealed read-only bundles gives the same guarantee for less CPU time.
- Trusting a single developer key file `trusted.pub` by default: replaced by repository root keys (record 0006); `--public-key` stays for offline sideloading and never imports the key into system trust.

## Consequences

The installer needs no launcher registration: the Shell discovers the bundle shortcut (record 0003). Updates, removal and crash recovery came later (record 0012). The key hierarchy that decides which keys a device trusts is the two-key trust model recorded in the workspace repository.

## References

- https://github.com/xila-project/applications/pull/34
- https://github.com/xila-project/applications/issues/18
- `executables/package/README.md`
- `executables/package/src/`
