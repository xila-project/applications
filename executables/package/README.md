# Xila `package` (native CLI)

This is a **native Xila executable**, not the host-side `xila-package`
builder. It deliberately has no graphical interface, host filesystem access
or launcher registration.

```text
sudo package install dev.xila.clock
sudo package install dev.xila.clock@0.1.0 --repository xila
sudo package install /temporary/clock.xpk
sudo package install /temporary/clock.xpk --registry-files /temporary/registry
sudo package install /temporary/clock.xpk --public-key /temporary/developer.pub
sudo package install /temporary/clock.xpk --allow-untrusted
sudo package upgrade dev.xila.clock
sudo package upgrade /temporary/clock-0.2.0.xpk
sudo package upgrade dev.xila.clock@0.1.0 --allow-downgrade
sudo package rollback dev.xila.clock
sudo package rollback dev.xila.clock /temporary/clock-0.1.0.xpk --public-key /temporary/developer.pub
sudo package upgrade /temporary/clock-0.3.0.xpk --public-key /temporary/new.pub --rotation /temporary/2.json
sudo package install dev.example.sensor --allow-services
sudo package remove dev.xila.clock
sudo package recover
package list
package info dev.xila.clock
package info dev.xila.clock@0.2.0 --repository xila
package search clock
sudo package repository add community https://registry.xila.example
package repository list
sudo package repository remove community
```

The package command requests HTTPS URLs. The HTTPS-only redirect guarantee
applies when the platform transport enforces HTTPS on every hop. On builds
that verify server certificates, the active trust store must also trust
the server that hosts the release archive.

## Trust

The device trusts the **root keys of its configured repositories**, never a
developer key on its own. Installing checks, in order: the repository's root
key, then its repository key and signed registry entry. The entry supplies the
package key for manifest verification. The manifest supplies each file hash.
The installer stores the package key in the installed origin. To upgrade to a
new key, it requires every signed rotation from the installed generation to
the offered generation. One upgrade accepts at most 32 rotations.

- `package install NAME` resolves the package in the configured repositories
  and downloads the archive the registry entry pins (SHA-256 and size). It
  checks them during the download, then again on the blocks that it extracts.
  `package install` and `package upgrade` name each package and its version
  before its download starts.
- `package install ARCHIVE` reads the archive's manifest, finds the registry
  entry of that exact name and version in the configured repositories, and
  requires the entry to pin this archive. Only registry metadata is fetched;
  the archive never leaves the device.
- `--registry-files DIRECTORY` reads this metadata from a local directory, for
  a device without a network. The checks are the same. See
  [Local registry files](#local-registry-files).
- `--public-key PATH` instead verifies a local archive with an explicitly
  trusted suite-tagged public key file for offline sideloading. The key does
  not become trusted for other packages. The installed origin pins it.
- `--allow-untrusted` is an explicit temporary override that accepts an
  unsigned or unknown publisher. It still verifies the complete manifest,
  SHA-256 inventory, file order, TAR headers, end marker, compatibility and
  sizes. It must not be used for unattended deployment.

The result line ends with `Verified.`, or says that the publisher is not
verified. After a new installation, the command also prints the command that
starts each program of the package.

An upgrade of a package that pins a developer key needs `--public-key` with
that key. To change the key, also give `--rotation PATH`, the rotation record
that the previous key signed, with its signature at `PATH.sig`
(`xila-package registry rotate` writes both). One upgrade accepts one record.
`--allow-untrusted` cannot upgrade a pinned package. To replace the pin, run
`package remove` and install again. That keeps the user data.

The `discard-developer-key` Cargo feature replaces a pinned package in one
transaction. It is off by default. Use it when the developer lost the key.

```text
sudo package upgrade /temporary/clock-0.4.0.xpk --allow-untrusted --discard-developer-key dev.xila.clock
```

The option names the package that loses its pin. The command refuses an archive
of another package. It does not authenticate the publisher of the new archive,
and the new installation pins no key. The command shows the fingerprint of the
old key only after the replacement, as a record. Nothing ties the new archive to
the installed package. Before you run the command, get the SHA-256 of the
archive from the developer another way and compare it. To pin a key again, give
`--public-key` with the next version. The option does not apply to a package
from a repository, to `--all` or with `--allow-downgrade`. See decision 0073.

The installer records a first developer key as generation 1, because the key
file has no generation. So it refuses the records of a key that rotated before
its first installation on this device.

No signature verification happens at launch. The OS protects installed
package contents and manifests from unprivileged writes.

The installer saves the accepted root and index versions, the root and
repository keys of the accepted root, and the minimum signature policy for the
root, repository and package roles. It uses those values when it verifies the
next publication, including after a restart. A check that accepts nothing new
does not write them again.

The key in the configuration only authenticates the first root. After that, the
saved root keys authenticate `root.json`. When none of them signed it, the
installer reads `roots/<version>.json` for each version from the saved one, and
each version must have a signature of the version before it. So a repository can
replace its root key, and a removed root key no longer authorizes anything. The
installer refuses the repository when a version is missing.

The installer authenticates the root first, then the signature, the version and
the expiry of the index. `package install` and `package upgrade` save a new root
before they read the index, so an expired index does not keep a removed root key
in use. The commands that only read, such as `package search`, save nothing.

When a new root removes a repository key, the installer accepts an index of any
version once. The holder of the removed key can have signed an index with a very
high version, which must not block the new key.

A repository file in the system image can have a `root_version` other than 0. It
is the version that the configured key signed. A device with this file can follow
the versions after it. With 0, the configured key must sign the current root.

The saved state has its own `format_version`. The installer refuses another format
and a damaged state. Remove the repository with `package repository remove`, then
add it again. The installed packages stay.

`package repository list` reports such a state as a warning and lists the other
repositories.

The installer also refuses the origin record of an older system or a damaged one,
because it pins the package key. `package list` and `package search` report it as
a warning. `package remove` removes the package and the record. Then install the
package again. The user data stays.

The installer refuses a registry index after its expiry date. It compares the
date with the system clock. Board firmware starts this clock at its build date
or later, and the verified HTTPS client does not connect with an earlier time.
An index that expired before the build is therefore always refused. When the
clock is late, the installer can accept an index that expired after the build.
When the clock is too far in the future, the installer refuses a valid index,
and the message says to compare the clock with `date`. The installer accepts
the index again when the clock is correct.

A repository that requires a hybrid root needs a hybrid root pin. Supply
a repository pin as a suite name and canonical Base64 payload, for example
`ed25519:<base64>`.

The installer reads only a registry `root.json` of format 3. It refuses a root
of another format and reports both formats. The installer does not install
firmware and does not enable the `firmware-update` feature of
`xila-package-manager`. It still requires that a key of the `firmware_keys` list
has no other role.

Enable the `slh-dsa-sha2-128s` Cargo feature to verify SLH-DSA-SHA2-128s
signatures and the Ed25519 hybrid. It is off by default. Check the target
stack margin before enabling it in firmware. The Cortex-M4 verifier probe
used 28,096 bytes of stack for hybrid verification. The Nano 33 BLE installer
measurement is tracked in [package_manager #126](https://github.com/xila-project/package_manager/issues/126).

The suite-tagged formats require new signed archives, repository pins and
installed origin records. Before updating a device, keep independent evidence
of its trusted keys and package origins. Reseed the device with verified new
pins and packages, or migrate those records from the independently trusted
state.

## Local registry files

`package install ARCHIVE --registry-files DIRECTORY` installs an archive on a
device without a network. `package upgrade` has the same option. The directory
has the layout of the registry. Each file needs its signature in `<file>.sig`:

| File | Necessary |
| --- | --- |
| `root.json` | always |
| `index.json` | always |
| `packages/<name with / for each dot>/<version>.json` | always, for the version of the archive |
| `rotations/<name with / for each dot>/<generation>.json` | for each package key after the installed one |
| `roots/<version>.json` | for each version from the saved one, when no saved root key signed `root.json` |

- The device trusts the root key of its configured repository, not the
  directory. With more than one repository, select one with `--repository`. An
  upgrade uses the repository of the installed package.
- Each check of a network installation applies: root key, repository key, entry,
  withdrawal, package key, signature and hashes. The code is the same.
- The installer refuses a missing, changed or older file. With this option it
  does not send a request, and it does not use a weaker check.
- The option does not apply with `--public-key` or `--allow-untrusted`, to a
  package name or to `--all`.
- The device saves the accepted versions, as with a network. It then refuses an
  older root or index from the directory and from the server.

Three limits are important for a device without a network:

- **The expiry date depends on the clock.** Board firmware starts the clock at
  its build date. Until the clock is set, the installer only refuses an index
  that expired before the build of the firmware. It does not find an index that
  expired after the build. Before the installation, an administrator sets the
  present UTC time:

  ```sh
  sudo command_line_shell -c 'date --set 2026-12-25T12:00:00Z'
  ```

  A board without a real-time clock loses the time at each restart. If the clock
  has no time, the installer refuses the index.
- **The device does not learn that the registry removed a repository key.** A
  root document has no expiry date. The device refuses only a root that is older
  than its saved version. The repository file of the image gives the first saved
  version. A person who has a removed repository key can thus prepare files that
  the device accepts, and a correct clock does not prevent this. Get the files
  directly from the registry.
- **The first index has no saved version to compare with.** A new device accepts
  an older index that is signed and not expired. Such an index can list a version
  that the registry withdrew later. Copy the files from the registry immediately
  before the installation.

A package that was installed with `--public-key` has no repository. Remove it
first, then install it again with `--registry-files`. The user data stay.

See [decision 0084](../../documentation/decisions/0084-install-a-local-archive-with-local-registry-files.md).

## Installation, upgrade and removal

The installer reads the archive in 512-byte blocks through the Xila VFS and
`tar-no-std`, using the shared incremental verification of
`xila-project/package_manager`, into a newly created private quarantine
directory (`/applications/bundles/.incoming-*`), then seals it read-only.
The directory gets `.xila/manifest.json` after the signature check. It does not
get `.xila/manifest.sig`, because nothing checks the signature after the
installation.
The installed origin records the SHA-256 of the blocks that it extracted.

It then hands it to package_manager's crash-consistent installation
transactions (`xila_package_manager::installation`). A journal at
`/configuration/system/packages/transaction.json` describes each operation
before its first step, and only single renames inside
`/applications/bundles/` change what is installed:

- **install** makes the sealed directory `/applications/bundles/<package-id>/`
  and records its origin in `/configuration/system/packages/installed/`;
- **upgrade** needs a strictly higher version from the repository the package
  was installed from (or another archive for a locally installed one). It moves
  the old bundle aside, activates the new one, then deletes the old one, so
  files the new version no longer ships disappear;
- **remove** moves the bundle aside, deletes its origin, then deletes it.

Upgrades and removals never touch user data, which lives outside the bundles
directory. Every command that changes packages first finishes or undoes an
operation interrupted by a crash or power loss, and deletes abandoned
temporary entries (`.incoming-*`, `.previous-*`, `.removing-*`,
`.download-*`); an interrupted upgrade always leaves the old or the new
version. `package recover` does only that, and `package list` warns when an
interrupted operation is pending.

The installer verifies each file hash only during installation. Nothing checks
an installed bundle for later damage, and `package recover` repairs only an
interrupted operation. To repair a damaged bundle, run `package remove <name>`
and then `package install <name>` (or install the archive again). User data
stays.

## Optional flash code store

The `prepare-webassembly-with-wamr` feature is off by default. It writes the WebAssembly modules of
installed packages to the code store of Core, prepared for the classic interpreter of WAMR. A running
guest then keeps no copy of its module in RAM. The board gives its `code_store::ImageIndex` to `main`,
on the thread that owns the store:

1. Open a store that only the installer writes. Start with an empty index. Without a store, return `None`.
2. Return the source limit of the runner and the space for one package in `ImageIndex::limits`.
3. Run `package recover` before the first launch. It also prepares missing images.
4. In the lookup of the runner, build a `CodeStoreEntry` with `CodeStoreEntry::FORMAT` from the
   image that has the requested original digest.

[Decision 0077](../../documentation/decisions/0077-bind-code-store-entries-to-package-transactions.md)
gives the record, the recovery rules and the limits. The installed file is always usable.

The `stored-native-programs` feature is also off by default. The installer then relocates each program
of a native package to the code store. The bundle gets a record of 42 bytes (`StoredRecord` of Core) in
place of the ELF file. A board that enables `native-stored-executables` of Core must also enable this
feature. If it does not, the build stops with a message.

With this feature, the installer refuses `--allow-untrusted` for a native package: use `--public-key`. It
also refuses a program with writable static data. An upgrade needs space for both versions
([decision 0090](../../documentation/decisions/0090-install-native-programs-in-the-code-store.md)).

The two features do not need each other. With `stored-native-programs` only, the installer does not link
WAMR, and `ImageIndex` has one function: `store`. With each of the two features, the crate has no
`PackageExecutable`: the board gives its index to `main`.

## Return to an older version

`package upgrade --allow-downgrade` also accepts a version that is older than
the installed one. Give one version of one package (`NAME@VERSION`) or one local
archive. The command refuses the option with `--all` or with a name without a
version. `upgrade --all` and the recovery never install an older version.

A bundle without an origin record follows the same version rule, with the
version in its manifest. It accepts each repository and key. If its manifest is
missing or invalid, remove the package and install it again.

The installed version itself is still refused. The other rules of an upgrade
apply: the archive comes from the same source, fits the target and the Xila
release, and the pinned package key authorizes it. So a version from before a
key rotation is refused. To install it, run `package remove` and then
`package install`. That keeps the user data.

The user data stay. An older version can fail to read them. A downgrade needs
the older archive, so a package from a repository needs a network.

### Return to the previous version

The `package-rollback` Cargo feature adds `package rollback` and the `previous:`
line of `package info`. It is off by default. An upgrade that keeps the source
and the package key records the replaced version and the SHA-256 of its archive.
The device keeps one such record for each package. A key rotation, a downgrade,
a discarded key and an upgrade without a key clear it.

```text
sudo package rollback dev.xila.clock
sudo package rollback dev.xila.clock /temporary/clock-0.1.0.xpk --public-key /temporary/developer.pub
```

The command is a downgrade to the recorded version, with the rules above. It
installs only the archive with the recorded SHA-256, also from a file:

- For a package from a repository, give only the name. The command reads a new
  signed index. It refuses a version that the index withdraws or does not list,
  or that has another SHA-256, before the download. A local copy of the archive
  saves the download, but the index still decides.
- For a package from a local archive, give the previous archive and its key with
  `--public-key`.

A version with services needs `--allow-services` again. A running service
continues with the old program until the next start of the device.

A rollback does not block the replaced version. `package upgrade NAME` and
`package upgrade --all` install the failed version again while the repository
lists it. They then also start its services again without a question, unless the
failed version has a new service, a service with more network rights, or a native
program in place of the WebAssembly runtime. To prevent it:

- On the device, do not run `upgrade --all` before the publisher releases a
  corrected version. Upgrade each other package by its name. The installer has no
  option to keep one package at its version.
- As the publisher, withdraw the failed version in the repository. No device then
  installs it from there.

If the device follows the list of a fleet that contains the package, the next check undoes
the rollback: `package fleet apply`, or the task of `start_fleet` without a person,
installs the version of the list again. The command gives a warning before the change. To
prevent it, the owner of the fleet signs a list with the working version.

See
[decision 0083](../../documentation/decisions/0083-roll-back-a-package-from-its-previous-origin.md).

## Withdrawn versions

A repository can withdraw a version with a security problem and give a reason.
`install` and `upgrade` refuse this version, also from a local archive that a
repository verifies. A local archive with `--public-key` or `--allow-untrusted`
reads no index, so it is not refused.

An installed version stays and continues to run. `package list` warns about it.
The command uses no network. It reads the state that the last `install`,
`upgrade` or `repository add` saved, so a device that runs none of them shows no
warning. The state holds at most 32 withdrawn versions for each repository. If
no newer version exists, install an older one with `--allow-downgrade`, or remove
the package.

## Check and upgrade installed packages

The `package-updates` Cargo feature enables two commands. It is off by default.

```text
package list --upgradable
sudo package upgrade --all
```

The first command lists the package name, installed version, available
version and repository. It reads signed metadata only. It needs no root
privileges and does not save repository state or download archives.

Both commands check each package against its recorded repository. They skip
local archives and bundles without an origin. Consecutive packages from the
same repository share one authenticated index, of at most 256 KiB. The command
keeps one index and one registry entry in memory at a time. It downloads the
index again after a package without a compatible release and can do so after a
failed check. If the connection fails during the download of the root or the
index, the command does not contact that repository again and reports its other
packages as failed. A connection that fails during another download affects only
one package.

`upgrade --all` reports each result. It accepts only a newer compatible
release with the pinned package key or a verified chain of rotations.
A withdrawn package without a newer release is a warning, not a failure.
Each upgrade uses its own journaled transaction. A failure leaves earlier
upgrades in place and the command continues with the next package. If the
recovery of a failed upgrade also fails, the command stops. No other package
can be upgraded before `sudo package recover` succeeds.

If a repository offers only older or incompatible releases, for example
because a release was withdrawn, the installed version stays. The command
writes a warning to standard error. This is not a failure.

Both commands stop between two packages on a shutdown request. They return a
failure status if a check or an upgrade fails, or if they stop early.

Another application can get the number of upgrades with `count_upgrades`, which
does the same checks. Settings uses it.

`list --upgradable` does not take the package lock. If another package
operation is running or was interrupted, the output names its package.

## Follow the list of a fleet

The `fleet` Cargo feature makes a device follow the signed list of its group. The
list names the exact packages that each device of the group must run. The feature
is off by default. The owner makes the lists with
[`xila-package fleet`](https://github.com/xila-project/package_manager/blob/main/documentation/run-a-fleet.md).

```text
sudo package fleet apply
package fleet status
```

Three files in `/configuration/system/packages/` put the device in a fleet:

| File | Content |
|---|---|
| `fleet.json` | The address, the fleet, the group, the public key, and the approval of services |
| `fleet.list` | The last accepted list with its signature |
| `fleet.credential` | Optional: the value of the `Authorization` header for the fleet source |

`xila-package fleet device` writes the first two on a computer, after it verified the
list. It also shows the packages, because the device asks no question: the owner of the
fleet key can select the programs of this device. An installation still needs a
configured repository, its signed entry and the package key.

Put the files in the storage image of a new device. A device that already runs needs no
new image. If it is in another fleet, leave this fleet first. Move the files to the
device, then copy them in this order. The paths below `/temporary` are examples:

```text
cd /configuration/system/packages
sudo cp /temporary/fleet.list fleet.list
sudo cp /temporary/fleet.json fleet.json.new
sudo mv fleet.json.new fleet.json
sudo package fleet apply
```

Without `fleet.json`, the device is in no fleet. `mv` gives the complete file its name in
one step, so a power cut during the copies leaves the device outside the fleet. Then do
the steps again.

If the fleet source asks for a credential, add these steps. Before you move the files,
make a directory on the device that no other user can read:

```text
mkdir /temporary/fleet
chmod 0700 /temporary/fleet
```

Move `fleet.credential` to this directory. Before the step with `mv`, copy it into a file
that already has the mode 0600, because `cp` keeps the mode of an existing file. Then
remove the first copy:

```text
sudo touch fleet.credential
sudo chmod 0600 fleet.credential
sudo cp /temporary/fleet/fleet.credential fleet.credential
sudo rm /temporary/fleet/fleet.credential
```

The device sends the credential only to the fleet source, and refuses each redirect of
this source. A device in another fleet must leave it first: the device could otherwise
send the new credential to the earlier fleet source.

To leave the fleet, remove `fleet.json` first. The packages stay:

```text
sudo rm /configuration/system/packages/fleet.json
sudo rm /configuration/system/packages/fleet.list
sudo rm /configuration/system/packages/fleet.credential
```

If the firmware runs the checks (see `start_fleet` below), a check can still be active after
you remove `fleet.json`, and can write a file again. Run `sudo package recover` after the
first command. While a check is active, it answers that another package operation is
running: repeat it until it succeeds. At the end, `package fleet status` must say that the
device is in no fleet.

The device verifies `fleet.list` with the key of `fleet.json` at each check:

- If the fleet key signed it for another fleet or group, the check stops with an error.
- If it is missing or damaged, or if the device cannot read it, there is no limit against
  an old list. The device writes a warning to the log, and accepts each list that the present key signed. This list is
  then the new limit. `status` gives an error until then.

`apply` reads the list of the group and saves it. It refuses an older list, and
another list with the same version. Then it installs, upgrades or downgrades each
package whose archive is not the one of the list. A check without a difference is
one request, and it writes nothing. A package that is not in the list stays.
If no package failed, `apply` then removes the packages that the list names for
removal, from each source.

The command needs the repository of each registry of the list, with the same
address. A refused package keeps its installed version, and the command continues
with the next one. The error line gives the name of the package and the problem. After a
failed connection to a registry, the command does not contact this registry again before
the next check.

A package with services needs the approval in `fleet.json`. An upgrade also keeps the
approval that root gave to the same services with `--allow-services`.

A package that comes from another source, or whose key does not continue the installed
one, stays refused. The owner then publishes a list that removes the package, and after
it a list that installs it.

The command installs with the same code as `install` and `upgrade`. For each package
that differs from the list, it reads the root, the index and the registry entry again,
each with its signature: six HTTPS requests, then the archive. The index can have up to
256 KiB. A refused package repeats these requests at each check. If the index does not
contain the version, there are only four requests. A refusal after the download, for
example of an incorrect archive or of its services, also repeats the archive. A full file
system does the same. After three such checks of one list, the task waits for one day. A
package without a difference sends no request.

When another key signed the list, the command follows the records in `rotations/`
from the saved key, at most 32 in one check. It saves a new key only with an accepted
list of this key.

`status` uses no network. It compares the saved list with the installed packages.
It also shows `restart-needed` when a service runs a program that is not installed
any more. Only the task restarts the device, and only if `fleet.json` permits it. It then
requests the restart after each check until the device restarts, also when a person ran
`apply`, when the check ended with an error, or when the task or a package command finished
a change of services that a power cut stopped. If this command runs before the board starts
the services, the device restarts one time without need. Do not permit the restart on a device whose file system loses its
writes at a restart, for example in RAM: this device installs the package again and
restarts again. `package list` marks each package of the list with `fleet`.

The firmware can call `start_fleet` one time at boot. It starts a task that first
finishes or undoes a package operation that a power cut stopped, as each command that
changes packages does. This repair needs no fleet and no network. It is skipped while
another package command runs, because that command did it. The startup application does
not wait for the repair, so it can start before its end. A board with a code store calls
`start_fleet` after its `package recover` ended, because only one of them can run.

The repair corrects only an operation that did not finish. It does not examine the files of
an installed package. If a file is damaged later, the check still finds the recorded archive
and changes nothing ([#783](https://github.com/xila-project/applications/issues/783)).
Remove the package, and the next check installs it again.

Then the task runs the check each hour, and after a failed connection sooner. It writes
its results to the standard output and error of the device, as a service does, and each
failed check to the log.

A check holds the package lock. Each read of a download has a time limit, but the complete
download has none. A very slow server can thus block the other package commands, and the
task stops only at the end of the download.

`upgrade --all` and the count of upgrades skip the packages of the list. The
command stops if the device has a fleet without a usable saved list.

`install`, `upgrade`, `rollback` and `remove` of one package still work. They give a
warning before the change:

- If the list selects the package, the next check restores its version. A package from a
  local archive with `--public-key` or `--allow-untrusted` is the exception: a check cannot
  replace it, fails, and then removes no package. Remove this package to follow the list.
- If the list removes the package, the next check removes it, also if it comes
  from a local archive.

[Decision 0082](../../documentation/decisions/0082-follow-a-fleet-list-in-the-package-installer.md)
gives the files and the reasons.

### Send the result to the owner

The `fleet-report` Cargo feature sends the result of a check to an address that the owner
configures. It is off by default. Without the file
`/configuration/system/packages/fleet.report`, the device sends nothing:

```json
{"format_version":1,"address":"https://fleet.example.com/reports","credential":"Bearer <token>"}
```

Copy this file as `fleet.credential`, with the mode 0600. A list cannot create or change it.
`credential` is the value of the `Authorization` header, or empty.

The report contains the fleet, the group, the target and the version of Xila, the saved list,
and each package that differs from it with a fixed word for the reason. It contains no message,
no network name, no serial number, and nothing about a package that is not in the list. The
receiver also learns the network address, the time of each start and when the device is off.
[The guide of the fleets](https://github.com/xila-project/package_manager/blob/main/documentation/run-a-fleet.md#receive-the-reports-of-the-devices)
explains the members and the words.

The device sends a report with a `POST` request after a check whose result is new, and again
after 22 hours. It sends one report at most three times in this period, and only one time for
each check. After a restart, it sends the report again. A report takes at most 30 seconds. A
failed report is a warning in the log, and it changes no package.
[Decision 0100](../../documentation/decisions/0100-send-the-result-of-a-fleet-check-to-the-owner.md)
gives the reasons.

## Services

The `package-services` Cargo feature installs the services of a package. It is
off by default. Without it, the installer refuses a package that has files
`services/<name>.json`, because the package would install and not work. The board
also needs the service supervisor of Core (`xila/services`), which defines the
[service files](https://github.com/xila-project/core/tree/main/subsystems/services#service-files).

A service starts at each boot without a login. The services of one package have
their own user, which is not root, and the home
`/users/service.<package identifier>` ([Core decision 0410](https://github.com/xila-project/core/blob/main/documentation/decisions/0410-run-each-packaged-service-as-its-own-user.md)).
**A native program can still take full control of the device**, because Xila has
no memory protection. The installer refuses a package with services. For each
service, it shows the program, the arguments and the network rights of the
service file. To accept the services, add `--allow-services`.

If one service of a package has the right `connect`, all its services, native or
WebAssembly, can use the HTTP, HTTPS, MQTT and TCP clients of the device. Without
this right, Core refuses them each device in `/devices/network`
([Core decision 0429](https://github.com/xila-project/core/blob/main/documentation/decisions/0429-refuse-the-network-devices-to-services-without-the-right.md)).
The installer shows which case applies. It shows a warning if a service does not
start with the WebAssembly runtime.

- A newer version keeps the approval if the origin pins a package key and the
  version has only services that are installed, with the same or fewer network
  rights. The program and the arguments of a service can change. A new service,
  a new network right, a native program in place of the WebAssembly runtime and
  `--allow-downgrade` need the option again.
  `package upgrade --all` does not accept the option.
- An upgrade and a removal keep the home. To delete the data, delete the files of
  the user in `/data/shared` first, then the home. If a later version or another
  package with this identifier has services, they get the data that stayed. The
  installer shows this.
- A change that fails gives back the service files that were there before it. It
  does not enable another service of the installed version.
- An upgrade writes a service file again, also after an edit. A file that the
  administrator removed counts as a new service.
- The installer writes `/system/services/<package identifier>.<name>.json` and
  replaces `@bundle/` at the start of a value with the path of the bundle.
- It refuses a service name with a period or with more than 64 bytes, a file that
  Core cannot read or that has more than 512 bytes, and a package that brings
  the device above 8 services.
- A network right needs the capability `network.connect`, `network.listen` or
  `network.resolve` in the manifest.

A change takes effect at the next boot. A service that runs during an upgrade or
a removal continues until it ends or the device restarts.

After a power cut, no service starts that differs from the installed version.
`package list` reports the interruption. Until `package recover` or the next
command that changes packages, a service that the upgrade changes, adds or
removes does not start. Decision
0064 gives the details.

## Native packages

A package whose target does not start with `wasm32-` holds native code. Every
`wasm32-*` target is WebAssembly, and the installer runs only `wasm32-wasip1`.
The installer installs a native package when
`xila_package_manifest::target_compatible` accepts the target of the package
for the target that the installer was built for. For example,
`riscv32imc-unknown-none-elf` installs on a `riscv32imac-unknown-none-elf`
build, and the reverse does not. The Xila version of the package is its native
binary interface version and follows the rule of the other packages.

A native package follows the same trust rules as a WebAssembly package. It
installs from a repository, from a local archive that a repository vouches for,
with `--public-key` and with `--allow-untrusted`. The last option skips the
signature check. A build with `stored-native-programs` refuses this option for
a native package ([decision 0090](../../documentation/decisions/0090-install-native-programs-in-the-code-store.md)).
The repository key signs each
registry entry, which names the target of the archive. In the Xila registry,
the maintainer reviews each native archive that a Xila device can run. A signed
entry with a native target is the authorization to install that archive. Native
code runs with full trust and shares the address space of the kernel. The
installer checks the target and the Xila version on the manifest before it
writes the first payload file to the staging directory. See
[package_manager #140](https://github.com/xila-project/package_manager/issues/140)
and decision 0043.

A native package ships at least one file in `executables/` that does not end
in `.wasm`. The installer seals these files with the mode `0555`, so the
launcher can execute them. A shortcut can name the file, for example
`@bundle/executables/hello`. The files of a Wasm package stay at `0444`.

The launcher runs the file through a registered native loader. The platform
must register it and enable `native-executables` of Core. This feature starts
only the programs of installed packages
([Core decision 0409](https://github.com/xila-project/core/blob/main/documentation/decisions/0409-start-installed-native-programs.md)).
A board can also run native code in place from its [code store](#optional-flash-code-store).

The host tests build archives with the package manager's writer for the target
of the test host, install, upgrade and remove them, and check the refusals.
They launch the installed file through the launcher with a recording stand-in
for the loader. A test with the real loader needs the SDK toolchain and stays
in Core.

## Python packages

A package with the target `micropython` holds one Python program,
`executables/<name>.py`, and its libraries in directories next to it. The
`python-packages` Cargo feature installs these packages. It is off by default. The
firmware must then mount [`python`](../python/README.md) and
[`python_application`](../python_application/README.md). Without the feature, the
installer refuses the target, from a repository before the download.

**A Python program has the rights of native code.** Xila has no boundary between the
interpreter and the kernel, so capabilities do not protect the device against the
program. The trust rules of [native packages](#native-packages) apply: a signed
registry entry with this target is the authorization to install the archive. With
`stored-native-programs`, the installer refuses `--allow-untrusted` here too. The
program stays a file, because the code store holds native code only.

- The installer gives the program the mode `0555` and the libraries `0444`. The
  execute permission lets `python_application` start the program for each account.
- The installer refuses a Python package with a service: a device runs one Python
  script at a time, so a service would block each other script.
- It also refuses a Python package that requests a capability.
- The package does not name the features of the interpreter that it needs. On a
  firmware without `math`, for example, `import math` stops the program with an
  `ImportError`.

See [decision 0113](../../documentation/decisions/0113-install-python-applications.md).

## Move installed packages from format 2 or 3 to format 4

The installer reads only package format 4. It also refuses the repository
configuration that the system of a format 2 package wrote. Remove the old
packages and repositories with the old system.

Before you update the system, record each affected package identifier, its
repository or local archive, and the key you used to verify it. Record the name
and the URL of each repository. Make sure a
trusted format 4 release is available for each package. Record the replacement
identifier if it differs from the installed one.

1. Close the application. Back up its user data outside
   `/applications/bundles/`.
2. Run `package remove <old-package-id>` while the installer still accepts
   that identifier. Removal deletes the bundle and its recorded origin. Then
   remove each old repository with `package repository remove <repository>`.
3. Update the system. If the new system does not provide the repository, add
   it with `package repository add <repository> <url>`. Give a suite-tagged
   root key with `--root-key`, or compare the fingerprint that the command
   shows with the one that the repository owner publishes. Install the format 4 release with
   `package install <package-id> --repository <repository>`. For an offline
   install, use
   `package install <archive.xpk> --public-key <suite-tagged-key-file>`. A key
   file of the old format does not work. Verify the new file through the
   publisher of the package or another trusted channel before you install.
4. Restore the user data before you launch the replacement. Official package
   identifiers of format 2 were `xila.<name>`. They are now `dev.xila.<name>`.
   For each user,
   copy the backed-up files from `<home>/applications/xila.<name>/` into
   `<home>/applications/dev.xila.<name>/`. Keep the same relative paths,
   owner, group and permissions. Use the home directory of the account that
   runs the application.
5. Launch the application from its new shortcut. Check that it reads the
   restored data.

For Dashboard and Home Assistant, restore `configuration/configuration.json`
and `configuration/token` in the new application directory. For example, copy
the Dashboard token from `<home>/applications/xila.dashboard/configuration/token`
to `<home>/applications/dev.xila.dashboard/configuration/token`. Keep the
configuration directory private to its owner (`0700`) and restrict the token
to its owner (`0600`).

The installer preserves data outside the bundle. If you leave a format 2 or
format 3 bundle installed during the system update, its files stay on disk.
The Wasm loader refuses to run its executables. The Shell also ignores the
bundle-root `shortcut.json` of a format 2 bundle.
Keep the original archives until you verify the replacement.

## Information and search

`package info NAME` describes an installed package offline, from the manifest
verified at installation and kept in its sealed bundle, and from its recorded
origin. When the package is not installed, or when a version
(`NAME@VERSION`) or `--repository` is given, it describes the newest
compatible registry entry instead (or that version's entry), authenticated
from each repository's root key like an installation, and shows the installed
version next to it.

`package search [QUERY]` lists the packages whose name contains `QUERY`
(ignoring case) in each repository's signed index, with their newest listed
version, and marks the installed ones. It reads only the authenticated index
and fetches no registry entry, so it does not tell whether a version suits
this device: `info` and `install` check that. A repository that cannot be
reached is reported and skipped.

Both commands are read-only and need no privilege. They refuse a root or index
older than the one the device already accepted, but only commands that change
packages record a newer one.

`pkg` is not a separate program: a platform that wants the short name mounts
this same executable under it. Dependency installation will be planned by
`package install` itself, through package_manager's planner, once registry
entries declare dependencies.

## Exit status

A program that starts `package`, for example over the console of the device,
reads the exit status. The text on standard error is for a person and can
change.

| Status | Meaning | What helps |
| ---: | --- | --- |
| 0 | Success | |
| 1 | A problem that has no number of its own | The text on standard error |
| 2 | The storage or the code store is full | Remove an application |
| 3 | Another package operation runs, or the recovery of an interrupted one failed | Try again. If the status stays, run `package recover` and read the text |
| 4 | A local registry file is missing, the registry files expired or are older than the ones that the device accepted, or the clock has no time | Set the clock, and get the files again |
| 5 | The archive is damaged or not complete, a signature, a key or a digest is not correct, or the registry withdrew the version | Do not install this file |
| 6 | The package is not for this device, this firmware or this version of Xila, or a file has a later format or a later signature suite | Select another version, or update the firmware |
| 7 | The package has services that the administrator must accept | Accept them with `--allow-services`, or stop |

- These numbers do not change. A later version can add a number. A program
  treats a number that it does not know as 1.
- `upgrade --all` and `list --upgradable` end with 1 if the check of a package
  fails. A recovery that fails during `upgrade --all` or after an installation
  has the status of its own problem, often 1, and not 3.
- An error can come after the installation: "is installed, but not its
  services". The new version is then in place, and its services do not start.
  Run `package recover`. This command ends with an error if it cannot recover
  the services.
- With the feature `stored-native-programs`, a program with a damaged header can
  give 1 and not 5.
- The status helps to select a message. It is not a proof: read the origin
  record of the package after an installation.

See [decision 0107](../../documentation/decisions/0107-give-package-fixed-exit-statuses.md).

## Who may change packages

Only root can install, upgrade, remove or recover packages, or add or remove
repositories. Members of the `sudo` group can run these commands through
`sudo`. For example, run `sudo package install dev.xila.text-editor`.
The system package directories are writable by root only. Read-only commands
such as `package list` and `package repository list` need no elevation.

Application entrypoints are installed at e.g.
`/applications/bundles/dev.xila.clock/executables/clock.wasm` and can be run
through the existing Xila Wasm executable. There is no dependency solver,
capability grant prompt or launcher shortcut registration yet.

The application must be explicitly registered in each native platform's
`mount_executables!` invocation (see xila-project/platforms).

## Design decisions

- [0003. Let each application own its launcher shortcut](../../documentation/decisions/0003-app-owned-launcher-shortcuts.md)
- [0004. Install packages with a native command-line installer that quarantines and verifies at install time](../../documentation/decisions/0004-native-installer-with-quarantine.md)
- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0006. Resolve packages from several configured repositories](../../documentation/decisions/0006-several-configured-repositories.md)
- [0012. Upgrade, remove and recover packages through journaled transactions](../../documentation/decisions/0012-journaled-package-transactions.md)
- [0037. Choose the WebAssembly guest stack size per application](../../documentation/decisions/0037-per-application-guest-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0017. The package front end also provides the read-only info and search commands](../../documentation/decisions/0017-package-info-and-search-commands.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0026. Require root for package and time zone changes](../../documentation/decisions/0026-require-root-for-system-changes.md)
- [0043. Install native packages with the rules of WebAssembly packages](../../documentation/decisions/0043-install-native-packages-like-webassembly-packages.md)
- [0064. Install package services only on approval](../../documentation/decisions/0064-install-package-services-on-approval.md)
- [0073. Discard a pinned developer key only for a named package](../../documentation/decisions/0073-discard-a-developer-key-only-for-a-named-package.md)
- [0077. Bind code store entries to package transactions](../../documentation/decisions/0077-bind-code-store-entries-to-package-transactions.md)
- [0083. Roll back a package from its previous origin](../../documentation/decisions/0083-roll-back-a-package-from-its-previous-origin.md)
- [0084. Install a local archive with local registry files](../../documentation/decisions/0084-install-a-local-archive-with-local-registry-files.md)
- [0107. Give `package` fixed exit statuses](../../documentation/decisions/0107-give-package-fixed-exit-statuses.md)
- [0113. Install Python applications and start them from each account](../../documentation/decisions/0113-install-python-applications.md)
