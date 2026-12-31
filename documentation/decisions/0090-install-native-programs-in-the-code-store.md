# 0090. Install native programs in the code store while the archive is read

- Status: Accepted
- Date: 2026-12-25
- Source: Recorded ([Core #689](https://github.com/xila-project/core/issues/689))
- Crates: `xila-package-application`
- Related: [0043](0043-install-native-packages-like-webassembly-packages.md), [0077](0077-bind-code-store-entries-to-package-transactions.md), [Core 0424](https://github.com/xila-project/core/blob/main/documentation/decisions/0424-relocate-native-images-during-installation.md), [Core 0427](https://github.com/xila-project/core/blob/main/documentation/decisions/0427-start-installed-programs-from-store-records.md)
- Review trigger: A board has a RAM loader and a code store, an update needs a trial period, or a store of a board cannot hold two versions of its packages.

## Context

Core relocates an ELF file to its extent in the code store and gives a record of 42 bytes. The installer must
bind this image to the package transaction. The store and the file system cannot commit together.

## Decision

With the feature `stored-native-programs`, each program of a native package goes to the store. A program is
a file directly in `executables/` without the extension `.wasm`. The bundle gets the record in its place.

The installer relocates a program while it reads the archive:

1. Verify the signature of the manifest, the target and the Xila version. Stop if the store did not open.
2. Read the headers and the relocations of the program into the heap (4096 bytes or less).
3. Reserve an extent, then relocate and write each block of 512 bytes. There is no copy of the ELF file.
4. Compare the digest of the ELF file with the signed manifest. Compare the flash with the relocated bytes,
   and check the ELF rules on the flash.
5. Activate the image, then write its record in the staged bundle.
6. After the last file, verify the complete archive and commit the bundle with the journal.
7. Reconcile the store (0077). The previous image retires, or the new one after a refusal.

The record in the installed bundle is the only owner of an image. Without a committed record, nothing starts
an active image, and the next reconciliation retires it.

### Refused packages

The installer refuses a program with writable static data, and each other program that Core cannot relocate.

This changes the rule of record 0043 for `--allow-untrusted`. A build with this feature refuses the option for
a native package, because the code executes in place with all the rights of the firmware. A developer can
install with `--public-key`. Each other build also refuses the option (record 0043).

### Power cuts

| Cut | State after the recovery |
|---|---|
| During the write or the activation of an image | The previous version. The next installation uses the extent again |
| After an activation, before the commit | The previous version. The new image retires |
| In the commit | The version that the journal selects. The image of the other version retires |

### A full store

An upgrade needs space for both versions, because the previous one stays usable until the commit. If there is
no extent or no free entry, the installer retires, one time, the images that no record names and the prepared
WebAssembly modules. It keeps the images of the same package. The modules run from their files, and the
reconciliation after the command prepares them again if there is space. If this is not sufficient, the
installation stops. The error gives the flash for all programs of the package.

## Impact on the design priorities

On `thumbv7em-none-eabihf`, the feature adds 20696 bytes of flash to the installer (301176 to 321872) and no
static RAM. This includes the loader and the code store, which a board that starts stored programs already has.
Heap: not measured.

## Rejected alternatives

- Write the ELF file in the staged bundle, verify the archive, then relocate it. This needs space in the file
  system for the ELF file and writes it two times. The signed manifest already covers the bytes in the store.
- Relocate after the commit, as for WebAssembly modules. A failure would leave a program that cannot start.

## Consequences

A board with a RAM loader and a code store cannot select the loader for each program. On a chip with separate
addresses for data and instructions (ESP32-S3), Core refuses each program. If the address of the store or of
the startup accessor changes, the user must install the packages again.
