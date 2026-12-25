# 0084. Install a local archive with local registry files

- Status: Accepted (extends 0006)
- Date: 2026-12-25
- Source: Recorded ([Issue 516](https://github.com/xila-project/applications/issues/516))
- Crates: xila-package-application
- Review trigger: the registry changes its layout, or the installer reads the index as a stream

## Context

`package install ARCHIVE` needs a network to read the signed files of the registry. Four board releases have no network path for packages. Their users copy the archive over the console and install it with `--public-key` ([Platforms decision 0088](https://github.com/xila-project/platforms/blob/main/documentation/decisions/0088-console-file-transfer-in-releases-without-a-network-path.md)). This key comes from the user and replaces the trust chain of the registry. The device then finds no withdrawal, and the next upgrade cannot come from the registry.

## Decision

- `package install ARCHIVE --registry-files DIRECTORY` and `package upgrade` with the same option read the signed files from a local directory with the layout of the registry.
- One function reads each registry file. It uses the server or the directory. All checks after it are the code of the network path: limits, signatures, saved root and index versions, expiry, withdrawal, entry, rotation records and package key.
- A file that is not in the directory is an error. With the option, the installer sends no request.
- The option conflicts with `--public-key` and `--allow-untrusted`. It does not apply to a package name or to `--all`.
- The directory belongs to one repository. With more than one candidate, the user selects one with `--repository`.
- The directory is a parameter of the functions and not a field of the repository state, because the device saves that state.
- The expiry check does not change. Without a time, the installer refuses the index. Board firmware starts the clock at its build date, so until the clock is set, only an index that expired before the build is refused.

## Impact on the design priorities

- Flash memory: 1,384 bytes more for the installer (size probe, `thumbv7em-none-eabihf`, 2026-12-25: 298,936 bytes before, 300,320 after). A later correction of a message adds 36 bytes (calculated). About half is help text and messages. The limit for a Cargo feature was 1.5 KB, so there is none.
- RAM: no static RAM. The heap and the stack are not measured. The files use the same buffers and limits as the network path. The HTTPS client is not in use.
- CPU time: the same signature checks as with a network.
- Security and stability: the trust chain replaces a key that the user gives. The directory is not trusted. The device refuses a file that is not signed. It accepts an older signed root or index if it has not saved a later one.
- Maintainability: one parameter goes through the functions that read registry files.

## Alternatives that were rejected

- One file that contains all the registry files. It needs a new format, and a new reader on the device.
- Try the directory first, then the server. A missing file would then be hidden, and the result would depend on the network.
- Do not check the expiry without a network. A device with a correct clock would then accept an index that it refuses today.
- Keep only `--public-key`. The device then does not check the registry entry and the withdrawal.

## Consequences

- The repository file of the image gives the lowest root version. The index has no such version, so a new device accepts an older index that is signed and not expired by its clock, also when the registry withdrew the version later.
- A device without a network does not learn that the root key removed a repository key, because a root document has no expiry date. A person who has the removed key can prepare a directory with the older root, a new index and an archive, and the device accepts it. A correct clock does not prevent this. The user must get the files directly from the registry, and each new root must increase the root version in the image.
- An administrator sets the clock with `sudo command_line_shell -c 'date --set TIME'`, because Xila has no root login. A board without a real-time clock loses the time at each restart.
- The registry signs the index again regularly. A user copies new files for each installation.
- A package that was installed with `--public-key` has no repository in its origin record. The user must remove it and install it again to use the registry files. The user data stay.
- The `xila` command line does not copy the files yet, and the boards still document `--public-key`. Issue 516 lists this work.

## References

- [Issue 516](https://github.com/xila-project/applications/issues/516)
- [Decision 0004](0004-native-installer-with-quarantine.md)
- [Decision 0006](0006-several-configured-repositories.md)
