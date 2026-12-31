# 0114. Let Python scripts open files and devices

- Status: Accepted
- Date: 2026-12-31
- Source: Recorded ([Applications issue 534](https://github.com/xila-project/applications/issues/534))
- Crates: xila-python
- Review trigger: scripts must configure devices, a script must have more than 8 open files, or relative paths of installed programs must start at the current directory.

## Context

A script of record 0112 can read only its modules. It cannot keep a measurement, read a list of values or use a device in `/devices`. The feature `files` of the crate `micropython` 0.3.0 gives scripts the function `open` and the functions `listdir`, `ilistdir`, `stat`, `mkdir`, `remove`, `rmdir` and `rename` of the module `os`. It uses the trait `Files`, which `xila-python` already implements for `import`.

## Decision

- **Feature.** The Cargo feature `files` of `xila-python` is off by default. A firmware that enables it gives it to `python` and to `python_application`, because both use the same interpreter.
- **One table.** `import`, the files of a script and `os.listdir` use one table with 8 places. The table has one pointer for each place, and an open file or directory is on the heap of the system. A closed file thus costs 4 bytes on a 32-bit processor. Without `files`, the table has one place for `import`.
- **Limit.** The script gets the error 24 (`EMFILE`) at the ninth file. The host looks for a free place before it opens the file, so that this error does not make or empty a file.
- **Rights.** Each operation is a normal call of the virtual file system with the task of the script. `xila-python` does no check of its own. A new file has the owner and the mode of a file that the shell makes.
- **Waits.** A read, a write and a flush end at Control+C, as the other waits of record 0112. The script then ends, so the interpreter does not repeat the operation. A device that is not ready (`WouldBlock`) gives `NOT_READY`: the interpreter lets the other tasks run and tries again.
- **End of the script.** The table is outside the coroutine. Its drop closes the files that the script left open, also after an exception, `sys.exit`, Control+C and a cancellation. The system then only logs an error. `close` and `with` give it to the script.
- **Errors.** `OSError` has the number of Linux. The function `posix_errno` of Core gives the name of the error, and `xila-python` gives the number.
- **Kind of an entry.** `remove` of the virtual file system also removes an empty directory. `os.remove` and `os.rmdir` thus read the kind first, as the commands of the shell do.

## Impact on the design priorities

- RAM: 8 bytes of static RAM. While a script runs, the table uses 32 bytes on a 32-bit processor. An open file on the internal storage uses 512 bytes: 96 bytes for the file of the virtual file system, 160 bytes for LittleFS and its block of 256 bytes. The SD card has a block of 512 bytes. The object of the script uses 16 bytes of the heap of the script. 8 open files thus use 4 KiB.
- Flash memory: 13,952 bytes in the firmware of the WT32-SC01 Plus with the default features of `xila-python`. Without `files`, the image does not grow.
- CPU time: a search in 8 places for each `open`.
- Security and stability: a script gets no right that its account does not have. An installed program can now read and write the files of the account that starts it, as a native program.
- Maintainability: about 200 lines in `host.rs`, with no second layer above the virtual file system.

## Alternatives that were rejected

- A table without a limit. One script could then use all the memory of the system.
- The files in the table and not on the heap. The table then costs the size of 8 files for each script, also for a script that opens no file.
- A block of each file in memory, for `readline`. The file system already has a block of 256 bytes for each file, and a block would delay the bytes of a device.
- A list of the paths that a script can open. The permissions of the file system already apply to the account.
- Control operations from a script. Each class of devices has its own binary structures. This needs a module for each class.

## Consequences

- A script can use a device only if `read`, `write` and `seek` are sufficient. The README has the list. GPIO lines, I2C buses and sensors need a control operation first.
- A relative path starts at the current directory for `python`, and at the directory of the package for `python_application`, as for `import`. An installed program must use absolute paths for its data.
- The file system refuses to rename a file that is open, with the error 16 (`EBUSY`).
- `readline` and `for` read one byte in each call. `read` with a size is faster.

## References

- [Record 0112](0112-run-python-scripts-for-administrators.md)
- [Record 0113](0113-install-python-applications.md)
- [How the crate uses the files of the host](https://github.com/AlixANNERAUD/micropython_rust/blob/v0.3.0%2Bmicropython.1.29.0/documentation/how-to/give-files-to-scripts.md)
- `executables/python/src/host.rs`
