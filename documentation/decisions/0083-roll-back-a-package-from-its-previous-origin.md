# 0083. Roll back a package from its previous origin

- Status: Accepted
- Date: 2026-12-25
- Source: Recorded (https://github.com/xila-project/package_manager/issues/221)
- Crates: xila-package-application
- Review trigger: a board with large storage requires offline rollback without a local archive, or Core adds live service restart

## Context

After an upgrade succeeds, the new version can fail at run time. The installer
supports explicit downgrades with `package upgrade NAME@VERSION --allow-downgrade`,
but the administrator must know the previous version out of band and nothing
checks that the registry serves the exact archive that ran before. Keeping a
second extracted bundle on flash takes 84 KiB to 612 KiB per package, which
does not fit boards such as the WT32-SC01 (832 KiB storage).

Decision record 0038 of `package_manager` adds optional `previous_version` and
`previous_archive_sha256` fields to `Origin` on authenticated same-key upgrades
and clears them on key rotations, downgrades, discarded keys and untrusted
local upgrades.

## Decision

Put `package rollback` and the `previous:` line of `package info` behind the
optional Cargo feature `package-rollback` of `xila-package-application`. The
feature is off by default.

A rollback is a downgrade that accepts one archive only. The command:

1. reads the recorded pair, and stops without a request to the network if there
   is none or if `previous_version` is not older than the installed version;
2. pins `previous_archive_sha256` in the transaction session, as `package fleet
   apply` does with the archive of the list;
3. calls the code of `package upgrade --allow-downgrade` for this version.

The session refuses each archive with another SHA-256, at two places:

- before the download, with the SHA-256 in the signed registry entry;
- before the activation, with the SHA-256 of the bytes that were extracted. This
  check also applies to a local archive.

The same bytes have the same name, version and signature, so the command does not
compare them again. All other checks are those of a downgrade: the source, a new
signed index, the withdrawn versions, the pinned key and its generation, the
target and the approval of the services. The transaction, its recovery and the
code store entries are those of an upgrade.

`Origin::validate` does not compare the order of the two versions, and
`Mode::UpgradeOrDowngrade` accepts a newer version. So the command compares them.

## Impact on the design priorities

Measured on 2026-12-26 with `tools/size_probe` on `thumbv7em-none-eabihf`, with
the origin fields of `package_manager` record 0038 in each build. The base is the
commit `e585c419` with `package_manager` `155869a7`. No build contains the
feature `fleet`:

| Build | `.text` | `.rodata` | Flash | Difference |
| --- | ---: | ---: | ---: | ---: |
| `installer` | 265,852 | 38,540 | 304,448 | |
| `installer_rollback` | 267,876 | 39,796 | 307,728 | +3,280 |
| `installer_services` | 279,860 | 40,452 | 320,368 | |
| `installer_services,installer_rollback` | 282,036 | 41,988 | 324,080 | +3,712 |

Each build has 56 bytes of `.data` and 24 bytes of `.bss`.

- Flash memory: the feature adds zero bytes of this repository when it is off.
  The origin fields are in each firmware with the installer. Record 0038 of
  `package_manager` gives their cost.
- RAM: zero bytes of static RAM. The session holds one more `String` of 64
  bytes during the command.
- Storage: no additional block. The two fields fit in the block of the origin.
- CPU time: two comparisons of SHA-256 text for each rollback.
- Security and stability: a withdrawn version, another archive and a version from
  before a key rotation are refused.
- Maintainability: one command function and one check in the session.

## Alternatives that were rejected

- Keeping the previous bundle or archive on flash: too large for 832 KiB
  boards and blind to post-upgrade withdrawals when offline.
- Automatic trial rollback on crash: high flash cost across four repositories,
  false rollbacks on slow network startups and denial-of-service downgrade
  risk.
- Enabling `package rollback` unconditionally: violates the optional-feature
  rule for boards with small flash.
- A path of its own for the rollback, with its own checks and messages: it
  repeated the checks of a downgrade and cost 6,448 bytes of flash memory.

## Consequences

A board enables `package-rollback` to have the command. A package from a
repository needs a network, also with a local copy of the archive. A package from
a local archive needs the previous archive and its key. A device can go back one
version, because a downgrade clears the record.

A rollback does not block the replaced version. `package upgrade` and
`package upgrade --all` install it again while the repository lists it, and
`package list --upgradable` offers it. The last line of the command says so. An
upgrade keeps the approval if each service is already installed with the same or
more network rights, and if no native program replaces the WebAssembly runtime
([record 0064](0064-install-package-services-on-approval.md)). It then also starts
the services of the replaced version again without a question. To prevent this,
the publisher withdraws the version. If the device follows a fleet list that
contains the package ([record 0082](0082-follow-a-fleet-list-in-the-package-installer.md)),
the next `package fleet apply` undoes the rollback, because the list pins another
archive. The command gives the warning of `package upgrade` about it before the
change. The owner of the fleet then signs a list with the working version.

The command shares the messages of an upgrade. It first says that the package
was downgraded, then that the previous version is back.

## References

- [Application rollback via pinned-digest registry reinstall](https://github.com/xila-project/package_manager/issues/221)
- [0064. Install package services only on approval](0064-install-package-services-on-approval.md)
- [0077. Bind code store entries to package transactions](0077-bind-code-store-entries-to-package-transactions.md)
