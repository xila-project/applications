# 0077. Bind code store entries to package transactions

- Status: Proposed
- Date: 2026-12-25
- Source: Recorded ([Applications #489](https://github.com/xila-project/applications/issues/489), [Core #689](https://github.com/xila-project/core/issues/689))
- Crates: `xila-package-application`
- Related: [0075](0075-run-wasm-modules-from-the-code-store.md), [Core 0400](https://github.com/xila-project/core/blob/main/documentation/decisions/0400-store-immutable-images.md)
- Review trigger: A second writer needs the partition, the store receives native programs, or a board cannot keep the sealed file.

## Context

The [WebAssembly runner](0075-run-wasm-modules-from-the-code-store.md) needs an authenticated
selection after a restart. An activation in flash and a rename in the file system cannot commit
together.

## Decision

The feature `prepare-webassembly-with-wamr` of `xila-package-application` fills the store. It is
off by default. With it, `main` needs the image index of the board and `PackageExecutable` does not
exist, so a board cannot change packages without its index.

The package transaction does not know the store. After each command that changes packages, also
after a failure, the installer reconciles the store:

1. Take the package lock. Stop if the package journal is still open.
2. Clear the index. Stop if the board could not open its store: each program runs from its file.
3. Find the live claims: the origin of the package still has the archive digest of the claim, and the
   stored image has the digest of the claim. Retire each other active image. Then delete the other claims.
4. For each installed package with an authenticated key, select the images that exist. Prepare a
   missing one from the sealed bundle: reserve, read the file, compare it with the digest in the
   signed manifest, prepare, write, verify the flash, write the claim, activate.

`package recover` does the same. A board runs it with an empty index before the first launch.

A claim is a file in `/configuration/system/packages/images`, which only root can write. Its name is
the generation. A rename publishes it.

| Offset | Bytes | Field |
|---:|---:|---|
| 0 | 1 | Digest suite. 1 is SHA-256 |
| 1 | 32 | Digest of the prepared bytes |
| 33 | 1 | Format of the preparation. 1 is the format of 0075 |
| 34 | 4 | Number of the file in the manifest, little endian |
| 38 | 32 | SHA-256 digest of the archive |
| 70 | 96 or less | Package name |

The signed manifest gives the original digest, the length and the path of that file. Each format
keeps the first two fields and changes the format number.

The installer must be the only writer of the partition. It can then retire an image that no live claim
names, without knowing its history. The records of native programs below are the exception. This rule covers a damaged image, another format, a claim that
cannot be read, a new root file system beside an old store, and a retired image that a damaged bank of
the store returns. Only one claim of a program is live. A wrong retirement costs one preparation,
because the file stays. If a running program holds the extent or the memory is short, the program also
uses its file until a later command. Thus only a missing image or a different digest shows that an image
is wrong. After another error of the store, the claim stays live, and the runner checks the image again.
An error of the file system can still retire a correct image.

A module above a limit of `ImageIndex::limits` stays in its file:

| Limit | Default | Reason |
|---|---:|---|
| `source_bytes` | 4 MiB | The default source limit of the runner. A board gives the value of its runner |
| `package_bytes` | 256 KiB | Two times the largest released guest (110268 bytes), with a margin |
| `package_images` | 4 | A store has 32 records |

### Images of native programs

The bundle of a native program can have a record in place of the ELF file
([Core 0427](https://github.com/xila-project/core/blob/main/documentation/decisions/0427-start-installed-programs-from-store-records.md)).
The store then has the only copy of the program, so a wrong retirement costs an installation. The feature
`stored-native-programs` keeps each active image whose generation and digest are in a record. It does not
need `prepare-webassembly-with-wamr`: both features enable `code-store`, the common part with the
retirement and the rule for the journal. A native image has no claim. These rules apply:

- A record is a regular file of 42 bytes directly in `executables/`, with the execute permission and the
  magic bytes of a record. The installer gives this permission only to the programs of native packages.
  This does not use the manifest, so a damaged manifest does not cost an image.
- The installer refuses each archive file that starts with the magic bytes, also in WebAssembly packages.
  Thus a package cannot name or protect the image of another one.
- If the installer cannot read a directory, the attributes or a record, or if an allocation fails, no image
  retires and no claim goes away in this run. A bundle without `executables/` has no records.
- A damaged record or a record with an unknown version or suite protects no image. The installer writes a
  warning with the package.
- The installer does not hash these images. The start of the program does.

### Power cuts

The installed file is usable after each cut. The next reconciliation completes the store:

- A cut in the package transaction: the package recovery selects one version. The image of the other
  one retires.
- A cut in an activation or a retirement: the store has its old or its new state.
- A claim without an image: the installer deletes it.
- An extent without a record: the next preparation replaces it.
- An incomplete `.new` file: the installer deletes it, as a claim without an image.

### Failures

After a failure the program runs from its file. The installer writes one warning with the package,
the program and the error. The next command that changes packages tries again. The preparation comes
before the first erase, so a refused module costs no flash.

After a lost activation another image can use the same generation number. The installer compares the
digest too, so the claim is not live. `Store::next_active` and `Store::retire(generation, digest)` of
Core give the active images and check the digest of the record.

After a firmware update with smaller limits, an image above them keeps its extent until its package
changes.

## Impact on the design priorities

On `thumbv7em-none-eabihf`, a firmware that already has the runner and the store reader pays 10352 bytes
of flash for the installation (469928 to 480280) and no static RAM. With the feature off, the size
does not change.

The feature `stored-native-programs` adds 1184 bytes of flash to that firmware (480760 to 481944) and no
static RAM. While the installer reconciles, it needs a small amount of heap for each record.

The preparation needs heap for the module and for the structures of its validation, which
0075 lists. It does not need the interpreter stack or the linear memory of the guest. The installer
hashes each stored image one time after a restart. It yields between two images and between two
erases, but not in the hash or the preparation of one module.

## Rejected alternatives

- Write the image inside the package transaction. Both versions must then fit in the store, and a cut
  during the preparation leaves the package without an image.
- A second journal. A claim is enough, because the origin already selects the version.
- Prepare at the first launch. The runner would need write access and could stop other tasks during an erase.
- Native programs. The installation must first relocate the image to its extent
  ([Core 0401](https://github.com/xila-project/core/blob/main/documentation/decisions/0401-run-native-images-from-the-code-store.md)).

## Consequences

The sealed file and the prepared image both use storage. The board must run the installer on the
thread that owns the store. An upgrade while the old version runs can find the store full: the new
version then runs from its file until a later command prepares it.
