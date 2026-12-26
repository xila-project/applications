# 0064. Install package services only on approval

- Status: Proposed
- Date: 2026-12-24
- Source: Recorded ([Issue 539](https://github.com/xila-project/applications/issues/539))
- Crates: xila-package-application
- Review trigger: Core starts services from the bundles, or a device needs more than 8 services

## Context

Core starts the services of `/system/services/<name>.json` at boot and restarts them by policy (Core decision 0381). The supervisor accepts only files and programs that root alone can write. The services of one package run as one user, which is not root ([Core decision 0410](https://github.com/xila-project/core/blob/main/documentation/decisions/0410-run-each-packaged-service-as-its-own-user.md)).

A package can ship `services/<name>.json`, but nothing copies these files. The installer runs as root and writes files that root alone can write. So a copy gives each package with a service a program that starts at each boot, with the network rights of the service file and the devices that all users can open. A native program can also take full control, because Xila has no memory protection. An application starts only when a user starts it, with the rights of that user.

The installer changes a bundle in a journaled transaction (decision 0012). A service file is outside the bundle. A power cut can come between both changes. The recovery is not automatic at boot ([Issue 453](https://github.com/xila-project/applications/issues/453)), but the supervisor is.

## Decision

- The Cargo feature `package-services` contains all the code. It is off by default.
- The installer refuses a package with services, unless the administrator gives `--allow-services`. The message shows the home of their user, and the data that an earlier installation left there. This is the case if the home exists and no service of the package is installed: after a removal, and after a version without services. For each service, it shows the program, the arguments and the network rights, with escaped control characters. The rights belong to the user of the package, so the message shows the network clients of the device one time for all the services. The HTTP, HTTPS, MQTT and TCP clients need the right `connect` in one service file of the package ([Core decision 0429](https://github.com/xila-project/core/blob/main/documentation/decisions/0429-refuse-the-network-devices-to-services-without-the-right.md)). The message also says that a native program can take full control of the device. Each program other than the WebAssembly runtime counts as native, because Core finds the format in the first bytes of a file and not in its name. A new installation always needs the option.
- An upgrade keeps the approval if the installed origin pins a package key, and if each service of the new version is installed with the same or more network rights. A service that does not start the WebAssembly runtime must also replace a service that did not start it. The activation then requires a newer version from the same key or from a rotation that this key signed. A new service, a new network right, a native program in place of the WebAssembly runtime and a downgrade need the option again.
- Without the feature, the installer refuses a package with services. The package would install, but it would not work.
- `package upgrade --all` cannot give the approval.
- The installer writes `/system/services/<package identifier>.<name>.json`. A service name has no period. The last period therefore separates the name from the identifier, and a change of `dev.example.a` does not touch the services of `dev.example.a.b`.
- The installer reads the resolved file with the parser of Core. It refuses a file that Core would ignore, a network right that the manifest does not declare, and a package that brings the device above 8 services.
- A change has this order:
  1. Write the marker `<package identifier>.pending` with the digest of the approved archive.
  2. Add the suffix `.previous` to the name of each service file that is not in the new version with the same contents. Core ignores this name.
  3. Change the bundle, with the journal of decision 0012.
  4. If the origin of the installed bundle has the digest of the marker, write the service files of this bundle and remove the previous files. If the package is not installed any more, remove all its files. In each other case, give the previous files their names back.
  5. Remove the marker.
- The recovery of the bundles runs first. Then the recovery of the services does steps 4 and 5 for each marker. So a change that fails gives back the files that were there before it. It never reads a service from a bundle that nobody approved: a firmware without services can have installed this bundle.
- A recovery of the services that fails, for example because the origin cannot be read, is only a message. It keeps the marker. `package remove` must stay available to free space. An installation or an upgrade of this package stops until the recovery succeeds: a new marker would lose the digest of the approved archive.

## Impact on the design priorities

- Flash memory: 15,392 bytes more with the feature than without it (size probe, `thumbv7em-none-eabihf`, 2026-12-25). This includes the service file parser of Core, which a board with the supervisor already links. On 2026-12-24, before the text about the user of the services, the difference was 13,648 bytes. Of these, the comparison of an upgrade with the installed services used 648 bytes. With the feature off, the refusal of a package with services added 152 bytes.
- RAM: no static RAM. The installer holds the service files of one package, at most 4 KiB, during an installation. It checks the number of files before it reads the first one.
- CPU time: two directory reads for each command that changes packages.
- Security and stability: no package gets a program that starts at each boot without the approval of the administrator. After a power cut, no service starts that differs from the installed version. The supervisor keeps each service in its own task, so a failed service does not stop another one.
- Maintainability: the format and the limits come from Core. The transactions of package_manager do not change.

## Alternatives that were rejected

- Install the services of each signed package. The signature proves the publisher. It does not show that the administrator wants a program that starts at each boot.
- Install the package without its services, with a warning. A package without a screen then does nothing, and the reason is visible only one time.
- Ask a question on the terminal. A script and a device without a keyboard cannot answer it.
- Ask for the option at each upgrade. `package upgrade --all` could then never update a package with a service, so corrections would not reach a device without a screen.
- Compare also the program and the arguments. A new version of a program can do all that a new argument can do, so this gives no protection. The change from the WebAssembly runtime to a native program is different, because the runtime limits what each version of a module can do. So the installer compares only this.
- Ignore the service files without the feature. The package then installs and does not work.
- Write the services of the installed bundle after a failed change. This gives services to a version that nobody approved.
- Restrict the program of a service to the bundle. The runtime of a WebAssembly service is outside the bundle.
- Do the service steps in the transactions of package_manager. One journal would then cover both changes, but each user of that library would get two more storage operations. The marker gives the same result.
- Write the new service files after the bundle change only. After a power cut, the supervisor could then start the service of a removed version.

## Consequences

- After a power cut during an upgrade, a changed, a new or a removed service does not start until a package command runs. `package list` reports this state. A service whose file is the same in both versions can start if the bundle is there.
- A failed upgrade leaves the approved services of the installed version.
- To approve the services of a version that is already installed, remove the package and install it again.
- A firmware without the feature does not know the installed service files. If it removes or upgrades a package, the files stay.
- A removal keeps the home of the services, as it keeps the data of the users.

## References

- [Issue 539](https://github.com/xila-project/applications/issues/539)
- [Core decision 0381](https://github.com/xila-project/core/blob/main/documentation/decisions/0381-start-packaged-services-from-one-file-each.md)
- [Decision 0012](0012-journaled-package-transactions.md)
