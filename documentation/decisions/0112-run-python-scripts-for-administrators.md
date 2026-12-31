# 0112. Run Python scripts with MicroPython as a program for administrators

- Status: Accepted
- Date: 2026-12-30
- Source: Recorded ([Applications issue 534](https://github.com/xila-project/applications/issues/534))
- Crates: xila-python
- Review trigger: a board gets more than one interpreter at a time.

## Context

A user cannot write and run a program on the device without a compiler on a computer. Issue 534 compares the interpreters and selects MicroPython as native code in the firmware. The crate `micropython` 0.3.0 gives it a safe Rust interface.

The interpreter has one global state in C. Its public issue list has faults that let a script write to other memory. The crate corrects those that its authors know. A native program has no sandbox, so an unknown fault has the same effect.

## Decision

`xila-python` is the program `python SCRIPT [ARGUMENTS]`. A board enables it with a Cargo feature that is off by default.

- **Access:** `python::mount` gives the program the owner `root:sudo` and the mode `0750`, with `mount_executable_with_access` of Core. The mount of the other programs does not change. The kernel refuses each other account before the start.
- **Tasks:** the script runs in a coroutine of `xila-stackful`, in the task of the program. The other tasks run at each `poll`, file access, output and `sleep`.
- **Cancellation:** the interpreter, its heap, the files and the streams are outside the coroutine. Each operation that waits uses `suspend_on_cancellable`. A cancelled program thus gives back all that it holds, and the drop of the interpreter lets the next script start.
- **Stop:** Control+C ends each wait for the input, for a reader of the output, for the text of a module and in a sleep, with status 130. A script that sleeps thus does not wake the processor to look for a stop request. A closed output ends the script with status 1.
- **One script:** a second start ends with status 16 and a message, before the program reserves the stack and the heap.
- **Heap:** the last argument of `python::mount` gives its size, because a firmware for several boards knows only at the start if there is external RAM. `python_application` uses the same size: there is one interpreter. The size is 128 KiB with external RAM, and 32 KiB without.
- **Features:** `import`, `sys`, `time` and `input()` are always there. `extended-language` is on by default, because most scripts use slices, f-strings or `%`. `big-integers`, `float`, `math`, `json`, `extended-methods`, `struct`, `collections`, `binascii` and `array` are separate features. The README has their sizes.

## Impact on the design priorities

- RAM: 544 bytes of static RAM. While a script runs, the heap (32 KiB, or 128 KiB of external RAM) and 12 KiB of stack on a 32-bit processor.
- Flash memory: 111,048 bytes in the firmware of the WT32-SC01 Plus with the default features, and 147,304 bytes with all features. An image without the program does not change, apart from the noise of the link-time optimization (less than 2 KB).
- CPU time: none without a script. The program collects the output of a line before it writes, because each write can switch tasks.
- Security and stability: only an administrator can start a script. One long operation in C blocks the other tasks, and a fault of the interpreter can stop the board.
- Maintainability: 426 lines of Rust. The C code stays in the crate.

## Alternatives that were rejected

- A program for all accounts. A script could then use a fault of the interpreter to get the rights of the firmware.
- A sandbox in WebAssembly. The interpreter then needs the WebAssembly engine and more RAM.
- A queue for the second script. The user would see a program that does nothing.
- All features by default. They cost 36,256 bytes more, and `float` is not safe with Clang on Cortex-M or on RISC-V with floating-point registers.

## Consequences

- The collector is conservative, so an old address on the stack can keep a dead object. In the emulator of the ESP32-S3, a sieve with an array of 10,000 bytes in each round stopped with `MemoryError` in 16 of 16 runs with 32 KiB. With 64 KiB and with 128 KiB, it ended in 30 of 30 runs each, with 15 layouts of the stack. The larger size has a reserve for scripts with more data.
- A script is not for services. It can open files only with the feature `files` ([record 0114](0114-let-python-scripts-open-files.md)).
- `esp-rtos` stops a board with Wi-Fi when a coroutine runs during a task switch ([Platforms issue 946](https://github.com/xila-project/platforms/issues/946)). Platforms must handle this for an image with `python`.

## References

- `executables/python/`
- [Core decision 0212](https://github.com/xila-project/core/blob/main/documentation/decisions/0212-own-native-resources-outside-call-frames.md)
- [Limits of the crate](https://github.com/AlixANNERAUD/micropython_rust/blob/v0.3.0%2Bmicropython.1.29.0/documentation/reference/limits.md)
