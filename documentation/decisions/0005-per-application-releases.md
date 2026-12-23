# 0005. Release each Wasm application separately with release-plz and a signed bundle

- Status: Accepted
- Date: 2026-11-02
- Source: Recorded (https://github.com/xila-project/applications/pull/41, https://github.com/xila-project/applications/pull/204)
- Crates: all
- Review trigger: the Xila release policy (core#276) changes, or the first repository-wide release happens

## Context

Platforms seeds devices with released `.xpk` bundles instead of rebuilding applications from source. So every application needs its own versioned, signed release.

## Decision

Each application has its own semantic version in `executables/<app>/Cargo.toml`. release-plz creates the tag `xila.<app>-v<version>` and one GitHub release per application (`release-plz.toml`, git-only, nothing published to crates.io). On pushes to `main`, the `release` job runs `release-plz release`. It attaches the already signed `.xpk`, its `.sha256` sidecar and the `.pub` key. Those are built earlier in the same run. Releases are signed with the development Ed25519 key held in the `XILA_DEV_SIGNING_SEED_B64` Actions secret (package_manager record 0010 of that repository). The editable developer manifests live in `packaging/<app>.json`. They hold identity, entrypoint, `xila_version`, capabilities and the catalog metadata (`summary`, `license`, `source`, optional `homepage`), but no generated hashes. `tools/validate_manifests.py` keeps the manifest version in sync with the crate version and checks that the catalog `license` equals the crate license.

## Impact on the design priorities

- RAM: no runtime impact. This is a release-flow decision.
- Flash memory: no impact.
- CPU time: no impact.
- Security and stability: only the two release jobs get `contents: write`, only on pushes to `main`. Pull-request artifacts stay unsigned. The checksum establishes content integrity. Publisher identity comes from the signature and, at install time, from the registry.
- Maintainability: one release flow for all applications. The version-bump pull request syncs `packaging/<app>.json` through `validate_manifests.py --sync`.

## Alternatives that were rejected

- One release for the whole repository: rejected because applications must update independently of each other.
- Signing through OpenBao in a tag workflow: removed because OpenBao is unavailable (package_manager#43). Signing happens on `main` with the secret-backed key instead.

## Consequences

The registry generates one entry per released bundle from the signed archive (package_manager record 0009 of that repository). `xila_version` follows the Xila release compatibility rule (package_manager record 0013 of that repository).

## References

- [applications#41](https://github.com/xila-project/applications/pull/41)
- [applications#204](https://github.com/xila-project/applications/pull/204)
- `release-plz.toml`
- `packaging/`
- `tools/validate_manifests.py`

## Update for package format 3

Official manifests use the `dev.xila.<name>` namespace. Archive filenames
include this identifier. Release tags keep the `xila.<name>-v<version>`
pattern so release-plz can find prior releases.

Each package uses its own signing seed from the Actions secret
`XILA_PACKAGE_SIGNING_SEED_<APPLICATION>_B64`, where `<APPLICATION>` is the
uppercase matrix name, with underscores retained. On pushes to `main`, CI
passes only that secret to the reusable packaging workflow. Before signing,
the workflow derives its Ed25519 public key and compares it with the key for
the package identifier in [`packaging/public-keys.json`](../../packaging/public-keys.json).
A missing seed, unset public key or mismatch stops the job. Other runs use a
throwaway key.

Before the format 3 release, configure the ten signing secrets. In the same
release preparation, replace each `null` in `packaging/public-keys.json` with
the base64 encoding of the corresponding raw 32-byte Ed25519 public key.
For an existing raw public key file, use `base64 --wrap 0 <public-key-file>`.
Commit only the public keys. Format 4 registration uses each package's
public key at generation 1 and proof of namespace ownership. The release
workflow attaches the archives, digests and public keys. Registry
registration is a separate maintainer step.

## Update for suite-tagged signatures

The workflow checks out the same package manager revision as the installer.
It gives the builder the tagged seed file decoded from the application signing
secret. Before building a release, it compares the derived public key with
the suite-tagged pin in `packaging/public-keys.json`. Pull request runs generate
a disposable tagged key. The workflow attaches a suite-tagged `.pub` file to
each signed archive.

Before merging this update, provision the Base64-encoded tagged seed files
in the ten signing secrets. The existing public keys keep the same Ed25519
payload. Publish the new bundle format under fresh application versions.

## Update for packaging on pull requests

On a push to `main`, each application has its own packaging job. The job
receives the signing secret of its application only. In all other runs, one
job packages and verifies all applications with throwaway keys. This job has
no signing secret. It installs the toolchain and builds `xila-package` one
time, and not one time for each application. It tries each application and
then reports all applications that failed.

The list of applications is in the matrix of the `package` job in
`.github/workflows/ci.yml`, for the runs on `main`. The other runs use the list
of `tools/validate_manifests.py`. A test compares the two lists.

The job of a run on `main` uploads the artifact `package-<application>`, which
the `release` job reads. The job of the other runs uploads one artifact,
`packages`, with one directory for each application.

The packaging jobs link `xila-package` with the C compiler of the runner. They
install no system package.
