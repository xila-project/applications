# 0085. Publish a component inventory of each application bundle

- Status: Accepted
- Date: 2026-12-25
- Source: Recorded ([Issue 579](https://github.com/xila-project/applications/issues/579))
- Crates: none (release tooling in `tools/ci`)
- Review trigger: Cargo stabilizes its own component inventory, `cargo-cyclonedx` follows the feature resolver of the build, or a module links a native library.

## Context

Platforms publishes a CycloneDX inventory of each board image ([Platforms decision 0082](https://github.com/xila-project/platforms/blob/main/documentation/decisions/0082-component-inventory-of-board-releases.md)). It names each application bundle of the image only by its version and its digest. A module contains Rust packages too, and nothing names them. An integrator who must follow a vulnerability in a package cannot see which bundles contain it.

## Decision

Each release of an application has the file `dev.xila.NAME-VERSION-wasm32-wasip1.cdx.json`, a CycloneDX 1.6 document. `tools/ci/inventory.py` writes it in two steps.

1. After `mise run build:applications`, `mise run build:inventory` writes one document beside each module.
   - `cargo tree` gets the packages of all modules in one call. The build does the same, so Cargo unifies the same features. The script then follows the dependencies of each application.
   - `cargo-cyclonedx` gives the license, the package URL and the checksum of each package. Platforms uses the same tool and version.
   - The script adds the Rust standard library with the packages of other projects in it, for example `hashbrown`. `cargo tree` gets them from the sources of the library, with the packages and the features of the build.
   - It adds the module and the data files with their SHA-256 digests. It removes the email addresses of the package authors.
   - A package of another project with native code stops the script, until a person describes its library.
2. The job that signs the archive checks the document, then adds the digest of the archive. It compares the complete list of files with the module and with the data files of its own checkout. It refuses a document that does not name the package of the application, or that has a reference without a component.

The build job uploads the modules before it installs and starts `cargo-cyclonedx`. The documents are a second artifact. If the tool changes a module, the signed archive does not contain the change, and the signing job refuses the document. The signing job starts no new tool and downloads none, so the signing seed stays away from `cargo-cyclonedx`.

This order does not isolate the tool from the build job. The list of packages has the same trust as the module: both come from that job. The signing job cannot find a package that is absent from the complete document.

## Alternatives that were rejected

- Put the inventory in the archive. Each device would then store between 24 KB and 29 KB more for each application, and never read it.
- Use the inventory of `cargo-cyclonedx` without a change. It resolves the features of the complete workspace, so it names packages that no module contains.
- Share the script of Platforms in the same change. Four functions are identical (`commit_of`, `component_key`, `has_native_code` and `package_reference`). The parser of `cargo tree`, the selection of the components and the standard library do the same work with small differences. Both workflows already use `xila-project/workspace` at a fixed commit, so a common script is possible. It changes the release of Platforms and needs its own pull request in three repositories. Until then, a correction of the common part must go in both scripts.

## Impact on the design priorities

- RAM, flash memory and CPU time of a device: none. The modules and the archives do not change.
- Security: a reader can find the bundles that contain a package version. The inventory has no signature of its own. It holds the digest of the signed archive, and not the opposite.
- Maintainability: one script with tests, one pinned tool and one more file in each release.

## Consequences

- The list is the set of packages that Cargo gives to the linker. The optimizer can remove all code of a package that stays in the list.
- The packages of the Rust standard library have separate entries. A module can contain a second copy of the same package, so their references have the prefix `rust-standard-library/`. `wasi-libc` has no entry of its own.
- The document names the license of each package, but it does not contain the license texts.
- `modbus_mqtt` and `sensor_node` get an inventory in continuous integration only, because no release publishes them.
- Releases before this change have no inventory. A published release does not change.
