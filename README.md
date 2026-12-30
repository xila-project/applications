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

Official Xila applications live in this workspace. The guest binaries are calculator, clock, pixel painter, serpent, story writer, text editor, synth, weather, digits, dashboard, home assistant, Tile Merge, Hardware Lab, shortcuts and the services Modbus TCP to MQTT and Sensor Node. Web Server is a native service that a package installs (`mise run build:native`). The other crates are native applications linked into a platform runtime. `xila-wasm` provides the host runtime and guest API in this workspace; Platforms selects its host feature when assembling runtimes. Core and `package_manager` are branch dependencies in `Cargo.toml`, and `Cargo.lock` holds the commits.

[`examples/window`](examples/window) has a small window in C, C++ and Zig. Its programs need no Rust (see [`executables/wasm/README.md`](executables/wasm/README.md#c-c-and-zig-guests)).

Development and CI use Rust 1.100.0. The minimum supported Rust version is 1.100. Install [mise](https://mise.jdx.dev/) and the native development packages listed in the Core development instructions. `mise run build:applications` produces the Wasm guests in `target/wasm32-wasip1/release-wasm` and shrinks them with `wasm-opt`, restricted to the WebAssembly proposals the host engine enables; build the release bundles through this task. The task rebuilds the standard library for size and the released guests trap on panic without a message (see [`executables/wasm/README.md`](executables/wasm/README.md#guest-builds)). Every guest is linked with 1-byte linear memory pages. The stack size is set for each application: 16 KiB, or 32 KiB for Calculator and Story Writer (see [`executables/wasm/README.md`](executables/wasm/README.md#guest-linear-memory)). `mise run check:guest` checks the guest target. `mise run test:workspace` runs host tests; install Node.js 24 and run `npm ci` first for Core's graphics font converter. The Platforms seed images use the released bundles. To use local guests, package them with `tools/bundle_applications.sh` in the Platforms repository, set `XILA_BUNDLES_DIR` to the output directory and run `mise run image:native`.

For adjacent local checkouts, generate a Cargo config without changing the committed lockfile permanently:

```sh
python3 tools/local_overrides.py --core ../core --platforms ../platforms --output /tmp/xila-local.toml
cargo metadata --config /tmp/xila-local.toml --format-version 1
cargo test --config /tmp/xila-local.toml -p xila-command-line-shell --test integration_test --features xila/graphics_rendering_xrgb8888
```

Cargo records patched paths in `Cargo.lock`; regenerate the lockfile without the local config before committing. Use the same Core checkout for all patches, including transitive platform dependencies.

Editable format 3 package manifests live in `packaging/`. They record the
package identity and minimum Xila version (`xila_version`). The package
workflow stages the WASI executable and its shortcuts, then builds and
verifies a signed `.xpk` archive and its SHA-256 digest. Pull requests use a
test signing key. Release jobs publish the signed archive, its digest, the
presentation document and the component inventory in the GitHub release. The
inventory is a CycloneDX document (`.cdx.json`) that names the packages, the
module, the data files and the archive with their digests
([decision 0085](documentation/decisions/0085-publish-a-component-inventory-of-each-application-bundle.md)).
`mise run build:inventory` writes it after `mise run build:applications`. The
presentation document pins the README at
the released commit. The registry signs it when a maintainer adds it. Release
jobs also commit the archive to the `gh-pages` branch, which
GitHub Pages serves at
`https://xila-project.github.io/applications/packages/<identifier>/<version>/<file name>`
with CORS headers, so web pages can download it. Registry entries use that URL.
A published archive is never replaced
([package_manager#141](https://github.com/xila-project/package_manager/issues/141)).
If that step fails, run the `Publish bundles on GitHub Pages` workflow by hand:
it publishes the bundles of the latest releases again (or of the tags you give)
and skips the bundles that are already there.
Before Xila 1.0, the package requires the same Xila minor version. From
Xila 1.0 onward, the package requires the same major version and at least
its declared minor version. See the
[publication order of replacement releases](https://github.com/xila-project/package_manager/blob/main/documentation/application-bundles.md#publish-replacement-releases)
and [device migration steps](executables/package/README.md#move-installed-packages-from-format-2-or-3-to-format-4).

Each `packaging/<app>.json` also holds the catalog `metadata` of its application: `summary` (one line), `license` (SPDX expression, equal to the `license` of the application crate) and `source` (the HTTPS URL of the application's directory in this repository). `homepage` is optional. The signed manifest carries these values, and `xila-package registry entry` copies them into the registry entry of a release. Registry entries that exist already keep `"metadata": null`; the next release of each application carries the metadata. `tools/validate_manifests.py` fails if an application has no metadata or if its catalog `license` differs from the crate license, and `tools/ci/verify_package.sh` fails if the registry entry of a built package does not carry it.

The `presentation` section of each `packaging/<app>.json` names the application's `README.md` and the shortcut that gives its desk icon, relative to `executables/<app>/`. `xila-package presentation build` reads this section to make the presentation document of a release, which catalogs such as the website use to show the README ([package_manager#154](https://github.com/xila-project/package_manager/issues/154)). The package does not contain the README or its images, so a device never downloads them. Catalogs resolve relative images against the README at the released commit. For this reason, `tools/validate_manifests.py` applies these rules. Each `![` in a README starts an image of the form `![text](relative/path.png)`. The text has no brackets, backslashes, backticks or angle brackets. The path uses only ASCII letters, digits, `_`, `-`, `.` and `/`, has no `.` or `..` segment and no symbolic link, and ends in `.png`, `.jpg`, `.jpeg` or `.webp`. Reference-style images and HTML images are refused. Each image is at most 64 KiB. The README is at most 32 KiB. Screenshots are in `executables/<app>/screenshots/`.

CI uses separate mr-boxington caches: compiled objects for the host build and the `target` tree for the WASI build. On the first host Clippy run, mr-boxington reported 0 hits, 953 compilations without usable prior inputs or predictions, 26 bypasses and 0 seconds of estimated compiler work saved. This was a cold run; it does not establish warm-build reuse. Check subsequent job diagnostics and Cargo's build output before drawing cache conclusions.

`mise run localization:lint` runs Prettier on every JSON file, then `cargo i18n check` of [embedded-i18n](https://github.com/AlixANNERAUD/embedded_i18n), at the version of the crate that the applications use. The [reference](https://github.com/AlixANNERAUD/embedded_i18n/blob/main/docs/reference/catalog_checker.md) lists each rule. The task also enables the key style and French typography checks, and fails on each warning. If it reports `noncanonical`, write the canonical layout with sorted keys: `mise run localization:lint -- --fix`. After a conflict in a catalog, keep the messages of both sides, then run `mise run localization:lint -- --fix` to sort the keys again. Keys are dotted identifiers with lowercase snake_case segments. Add a key to the English catalog and to every other locale catalog in the same pull request. Edit catalog files directly in pull requests. CI performs no synchronization step.

Japanese (`ja`) catalogs are experimental and require native-speaker and
on-device layout review. Use `EMBEDDED_I18N_LOCALE=ja` for the guest build; strict translation checking
is enabled in each crate's `[package.metadata.i18n]`. A localized graphical runtime
must also collect these catalogs with `XILA_FONT_CATALOG_ROOTS` and use a Core
revision with Japanese font subsetting; see Core's embedded-font documentation
for the optional, verified Japanese source font. Catalog subsetting does not
provide arbitrary Japanese input or IME support.

## Application-owned shortcuts

Each WASI application can supply launcher shortcuts under
`executables/<app>/shortcuts/`. The developer manifest in
`packaging/<app>.json` records the package identity, minimum Xila version,
capabilities and catalog metadata.

The package builder stages the descriptors under `shortcuts/` and the binary
under `executables/`. The signed inventory covers all of these files. The
graphical Shell discovers the descriptors in the installed bundle when it
opens the desk.

A descriptor invokes `/applications/executables/wasm` with an argument such as
`@bundle/executables/clock.wasm`. The Shell resolves `@bundle/` against the
installed bundle root. The `main.json` descriptor also supplies the built-in
guest's window title and icon.


## Native package manager

The `executables/package` crate implements the native `package` command, which installs, lists, upgrades and removes packages. The device trusts the root keys of its configured repositories, never a developer key on its own; see the [package README](executables/package/README.md#trust) for the trust checks and the commands.

<!-- xila:footer:start -->

---

Part of **[Xila](https://www.xila.dev/)** ·
[Repositories](https://github.com/xila-project) ·
[Community](https://matrix.to/#/#xila:anneraud.fr)

Special thanks to [Martin Legand](https://www.behance.net/martinlegand) for generously designing the Xila logo.

<!-- xila:footer:end -->
