# 0113. Install Python applications and start them from each account

- Status: Accepted
- Date: 2026-12-31
- Source: Recorded ([package_manager issue 256](https://github.com/xila-project/package_manager/issues/256))
- Crates: xila-python-application, xila-package-application, xila-shell-shortcut
- Review trigger: a script runs in a sandbox, a board runs two scripts at a time, or Python libraries become packages of their own.

## Context

Record 0112 gives the program `python` to root and the group `sudo` only, because a script can use a fault of the interpreter to get the rights of the firmware. Package_manager can now build a package with the target `micropython`: one program and its libraries ([its record 0046](https://github.com/xila-project/package_manager/blob/main/documentation/decisions/0046-package-a-python-application-with-its-libraries.md)). A user without `sudo` must be able to start such an application, as each other application. The rule for `python` must stay.

## Decision

- **Second program.** `python_application PROGRAM [ARGUMENTS]` starts the same interpreter, and each account can start it. It accepts only the program of an installed package:
  - the path is `/applications/bundles/<package identifier>/executables/<name>.py`;
  - `is_controlled_by_root` of Core accepts the path, so no other account can replace the program or its libraries;
  - the file has the execute permission.
- **Execute permission.** The installer already gives the mode `0555` to the programs of each package that is not WebAssembly, and `0444` to the files of a WebAssembly package. So a `.py` file that a WebAssembly package hides does not start, although root owns it.
- **Import path.** The libraries are in directories next to the program, where `import` looks. Relative import paths resolve in the directory of the package.
- **Installer.** The Cargo feature `python-packages` accepts the target. It is off by default. The rules of native packages apply, because the target is not WebAssembly (`is_webassembly` of `xila-package-manifest`). The installer refuses `--allow-untrusted`, a service and each capability.
- **Shortcut.** A shortcut of a package can also start `python_application` with a program of its bundle as the first argument. `python` is not permitted there.

## Impact on the design priorities

Measured with `tools/size_probe` for `thumbv7em-none-eabihf`.

- RAM: no static RAM. A script uses the memory that record 0112 gives.
- Flash memory: 400 bytes in the installer with `python-packages`. Without the feature, the size does not increase. `python` grows by 48 bytes. `python_application` adds 2,476 bytes to a firmware with `python`, or less if the firmware already links the same functions of Core.
- CPU time: one check of the attributes for each directory of the path at each start.
- Security and stability: a signed registry entry with this target is the authorization to run the code, as for a native package. An account without `sudo` still cannot select the code that runs. An account selects only the arguments and the input.
- Maintainability: a crate of about 70 lines, and one more kind of program in the installer.

## Alternatives that were rejected

- The mode `0755` for `python`, with a check of the account in the program. The kernel would then not enforce the rule of record 0112.
- The set-user-identifier or the set-group-identifier permission. Core accepts the first one only when root starts the program, and does not apply the second one. The program would also run with the rights of another account.
- A new grant for each file in Core. The present permissions are sufficient.
- A start of `.py` files by the launcher of Core. The kernel would then know the interpreter.
- A check of the target in the installed manifest at each start. It reads and parses a file of up to 64 KiB, and the execute permission has the same information.
- A check that the program `python` exists before an installation. The node of an earlier firmware stays on the disk, so the check can be wrong. A Cargo feature is part of the same image as the interpreter.

## Consequences

- A firmware that enables `python-packages` must mount `python` and `python_application`.
- A program that runs while root replaces its package can import files of the new package. Stop the program first.
- An account can keep the interpreter busy with an installed program. `python` then ends with status 16.
- A program that gives its arguments or its input to `exec` or `eval` gives the rights of the firmware to each account. The review of the package must look for this.
- A native package can also contain a `.py` program that `python_application` accepts. This gives it no new right.

## References

- [Record 0112](0112-run-python-scripts-for-administrators.md)
- [Record 0043](0043-install-native-packages-like-webassembly-packages.md)
- `executables/python_application/`
