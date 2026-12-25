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
   - The script adds the Rust standard library, and the module and the data files with their SHA-256 digests.
   - A package of another project with native code stops the script, until a person describes its library.
2. The job that signs the archive compares the digest of the module with the document, then adds the digest of the archive.

The signing job starts no new tool and downloads none. It only reads the document of the build job, so the signing seed stays away from `cargo-cyclonedx`.

## Alternatives that were rejected

- Put the inventory in the archive. Each device would then store between 21 KB and 26 KB more for each application, and never read it.
- Use the inventory of `cargo-cyclonedx` without a change. It resolves the features of the complete workspace, so it names packages that no module contains.
- Share the script of Platforms. The two scripts have the parser of `cargo tree` and the selection of the components in common, about 80 lines. The rest differs. A common script needs a repository that both use at a fixed commit.

## Impact on the design priorities

- RAM, flash memory and CPU time of a device: none. The modules and the archives do not change.
- Security: a reader can find the bundles that contain a package version. The inventory has no signature of its own. It holds the digest of the signed archive, and not the opposite.
- Maintainability: one script with tests, one pinned tool and one more file in each release.

## Consequences

- The list is the set of packages that Cargo gives to the linker. The optimizer can remove all code of a package that stays in the list.
- The Rust standard library is one component. Its own dependencies and `wasi-libc` have no separate entries.
- The document names the license of each package, but it does not contain the license texts.
- `modbus_mqtt` and `sensor_node` get an inventory in continuous integration only, because no release publishes them.
- Releases before this change have no inventory. A published release does not change.
