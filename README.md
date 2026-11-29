<h1>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/brand/header-dark.svg">
  <img src=".github/brand/header-light.svg" alt="Xila Applications — Native applications and WebAssembly guests." width="1280">
</picture>
</h1>

[Documentation](https://www.xila.dev/docs/) ·
[Try Xila](https://platforms.xila.dev/) ·
[Community](https://matrix.to/#/#xila:anneraud.fr)

[![vulnerabilities](https://vulnerabilities.xila.dev/badges/ec9da1ebba70393a71cca07212ab2d8e.svg)](https://vulnerabilities.xila.dev/public/f0ccd3bd9ad5911664c0bed8fd1c3af4)

Official Xila applications live in this workspace. The guest binaries are calculator, clock, pixel painter, text editor, synth, weather, digits, dashboard and home assistant; the other crates are native applications linked into a platform runtime. `xila-wasm` provides the host runtime and guest API in this workspace; Platforms selects its host feature when assembling runtimes. Core and the Platforms test harness are pinned to Git revisions in `Cargo.toml`.

Development and CI use Rust 1.97.0. The minimum supported Rust version is 1.97. Install [mise](https://mise.jdx.dev/) and the native development packages listed in the Core development instructions. `mise run build:applications` produces the Wasm guests in `target/wasm32-wasip1/release-wasm` and shrinks them with `wasm-opt`, restricted to the WebAssembly proposals the host engine enables; build the release bundles through this task. Every guest is linked with 1-byte linear memory pages and a 32 KiB stack (see [`executables/wasm/README.md`](executables/wasm/README.md#guest-linear-memory)). `mise run check:guest` checks the guest target. `mise run test:workspace` runs host tests; install Node.js 24 and run `npm ci` first for Core's graphics font converter. The Platforms seed generator accepts the built binaries through its `--applications-dir` option.

This branch is part of a coordinated migration. The package publication workflow, local multi-repository overrides, and full integration and deployment checks are being completed before the migration can be considered ready.

For adjacent local checkouts, generate a Cargo config without changing the committed lockfile permanently:

```sh
python3 tools/local_overrides.py --core ../core --platforms ../platforms --output /tmp/xila-local.toml
cargo metadata --config /tmp/xila-local.toml --format-version 1
cargo test --config /tmp/xila-local.toml -p xila-command-line-shell --test integration_test --features xila/graphics_rendering_xrgb8888
```

Cargo records patched paths in `Cargo.lock`; regenerate the lockfile without the local config before committing. Use the same Core checkout for all patches, including transitive platform dependencies.

Editable version 2 developer package manifests live in `packaging/`. These contain application identity, entrypoint and minimum Xila version (`xila_version`) but **no generated hashes**. The reusable package-manager CI workflow stages each compiled WASI binary, builds and verifies a canonical `.app` bundle, and archives it as `.xpk` with a SHA-256 sidecar. Pull requests test the new bundle format without publishing them. A version tag matching all application versions can publish release assets. These archives are unsigned development packages: their checksums establish content integrity, not publisher identity. `xila_version` follows Xila's release compatibility rule (`0.x` requires an exact minor match; `1.0` and later require the same major and at least the declared minor version).

Each `packaging/<app>.json` also holds the catalog `metadata` of its application: `summary` (one line), `license` (SPDX expression, equal to the `license` of the application crate) and `source` (the HTTPS URL of the application's directory in this repository). `homepage` is optional. The signed manifest carries these values, and `xila-package registry entry` copies them into the registry entry of a release. Registry entries that exist already keep `"metadata": null`; the next release of each application carries the metadata. `tools/validate_manifests.py` fails if an application has no metadata or if its catalog `license` differs from the crate license, and `tools/ci/verify_package.sh` fails if the registry entry of a built package does not carry it.

CI uses separate mr-boxington target caches for host and WASI builds. On the first host Clippy run, mr-boxington reported 0 hits, 953 compilations without usable prior inputs or predictions, 26 bypasses and 0 seconds of estimated compiler work saved. This was a cold run; it does not establish warm-build reuse. Check subsequent job diagnostics and Cargo's build output before drawing cache conclusions.

`mise run localization:lint` checks application catalogs, placeholders, plural forms and semantic IDs. Tolgee keeps the existing `libraries/application_metadata` namespace for the moved shortcuts catalog; use `mise run translate:pull` to place that namespace in `libraries/application_shortcuts/locales` after a pull. No translation synchronization is performed automatically by CI.

Japanese (`ja`) catalogs are experimental and require native-speaker and
on-device layout review. Use `EMBEDDED_I18N_LOCALE=ja` for the guest build; strict translation checking
is enabled in each crate's `[package.metadata.i18n]`. A localized graphical runtime
must also collect these catalogs with `XILA_FONT_CATALOG_ROOTS` and use a Core
revision with Japanese font subsetting; see Core's embedded-font documentation
for the optional, verified Japanese source font. Catalog subsetting does not
provide arbitrary Japanese input or IME support.

## Application-owned shortcuts

Each WASI application owns its graphical Shell shortcut alongside its Rust
sources at `executables/<app>/shortcut.json`. The source manifest in
`packaging/<app>.json` only defines package identity, minimum Xila version requirements,
capabilities and executable metadata; **the shortcut itself never lives in
`packaging/`**.

The shared package builder stages that JSON as `shortcut.json` at the bundle
root, alongside `bin/<app>.wasm`. The generated runtime manifest authenticates
**both files** with SHA-256. Once the native `package install` command publishes
the bundle to `/applications/bundles/<package-id>/`, the graphical Shell
discovers its `shortcut.json` automatically when it next opens the desk, without
a duplicate shortcut in `/configuration/shared/applications/shortcuts`.

Shortcuts invoke `/applications/executables/wasm` with an argument such as
`@bundle/bin/clock.wasm`; the Shell resolves `@bundle/` against the installed
bundle directory. The source descriptor is validated both before packaging and
by graphical Shell tests. No signature is checked again at launch.

## Native package manager

The `executables/package` crate implements the **native Xila CLI-only** command `package install` / `package list` (registered in the native Platforms example), with bounded-memory TAR + SHA-256 verification at **installation**, not at launch. It trusts `/configuration/system/packages/trusted.pub` by default, accepts an explicitly supplied `--public-key`, and has an explicit `--allow-untrusted` override for unknown/unsigned publishers. Even with that override, invalid TARs or SHA-256 mismatches always fail. See [package CLI documentation](executables/package/README.md). CLI installation does not yet create launcher shortcuts, manage updates or download packages.

<!-- xila:footer:start -->

---

Part of **[Xila](https://www.xila.dev/)** ·
[Repositories](https://github.com/xila-project) ·
[Community](https://matrix.to/#/#xila:anneraud.fr)

Special thanks to [Martin Legand](https://www.behance.net/martinlegand) for generously designing the Xila logo.

<!-- xila:footer:end -->
