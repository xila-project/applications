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
3. Resolve each claim. If the origin of the package no longer has the archive digest of the claim,
   retire the image, then delete the claim.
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
keeps the first two fields, so a firmware with another format can retire the image.

The claim comes before the activation, and the retirement comes before the deletion of the claim.
Each active image thus has a claim while the file system and the store have the same history. The
installer must be the only writer of the partition.

A module above a limit of `ImageIndex::limits` stays in its file:

| Limit | Default | Reason |
|---|---:|---|
| `source_bytes` | 4 MiB | The default source limit of the runner. A board gives the value of its runner |
| `package_bytes` | 256 KiB | Two times the largest released guest (110268 bytes), with a margin |
| `package_images` | 4 | A store has 32 records |

### Power cuts

The installed file is usable after each cut. The next reconciliation completes the store:

- A cut in the package transaction: the package recovery selects one version. The image of the other
  one retires.
- A cut in an activation or a retirement: the store has its old or its new state.
- A claim without an image: the installer deletes it.
- An extent without a record or an incomplete `.new` file: the next preparation replaces it.

### Failures

After a failure the program runs from its file. The installer writes one warning with the package,
the program and the error. The next command that changes packages tries again. The preparation comes
before the first erase, so a refused module costs no flash.

After a lost activation another image can use the same generation number. The installer thus
compares the digest before it retires.

Limits until Applications uses a Core with `Store::retire(generation, digest)`: the present function
does not compare the digest, so the installer first acquires the image, which hashes its bytes.
A damaged image fails this check. It is never selected, and the installer prepares another one, but
its extent and its claim stay until the store is erased. A claim that cannot be read or has an
unknown digest suite also stays. Without a claim, an active image is never found: a new root file
system beside an old store loses the claims, and a damaged bank of the store can return a retired
image. Core must first list its active images. No board can use the feature before that.

## Impact on the design priorities

On `thumbv7em-none-eabihf`, a firmware that already has the runner and the store reader pays 9408 bytes
of flash for the installation (465072 to 474480) and no static RAM. With the feature off, the size
does not change (289144 bytes for the command alone).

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
