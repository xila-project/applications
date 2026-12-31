# Python

`python SCRIPT [ARGUMENTS]` runs a Python script with [MicroPython](https://micropython.org/) 1.29.0, through the crate [`micropython`](https://crates.io/crates/micropython). Mount it with `python::mount`, which also takes the [size of the heap](#memory). The firmware must be able to run coroutines (`xila-stackful`).

```sh
python /users/alix/measure.py 10
```

- `import` finds the files in the directory of the script.
- `sys.argv` has the path of the script and the arguments. The exit status is the value of `sys.exit`. An error of the script gives status 1, and the traceback goes to the standard error.
- Control+C stops the script with status 130, also during `input()` or `sleep`, or while nothing reads the output. The `finally` blocks do not run.
- If the output is closed, for example because the SSH session ended, the script stops with status 1.

## Access

Run trusted scripts only. The interpreter is C code in the firmware, and there is no sandbox: a script that finds a fault can crash the board or write to other memory. For this reason, the program has the mode `0750` and the owner `root:sudo`. Root and each member of the group `sudo` can start it, and the kernel refuses the other accounts. [`python_application`](../python_application/README.md) starts the Python programs of installed packages for each account.

A script opens files with the rights of the account that runs it. Members of `sudo` do not need the command `sudo`.

## Files and devices

With the Cargo feature `files`, a script can use `open`, and `listdir`, `ilistdir`, `stat`, `mkdir`, `remove`, `rmdir` and `rename` of the module `os`:

```python
with open('/devices/random/source', 'rb') as source:
    value = source.read(1)[0]
with open('values.txt', 'a') as file:
    file.write(str(value) + '\n')
```

- The file system applies the permissions of the account that runs the script. An error is an `OSError` with the number of Linux, for example 2 for a missing file and 13 for no permission.
- A relative path starts at the current directory. For `python_application`, it starts at the directory of the package, so use absolute paths for data.
- At most 8 files can be open. The next `open` gives the error 24. `import` and `os.listdir` also need one of these places for a short time. An open file uses 512 bytes of the memory of the system, and 16 bytes of the heap of the script.
- The end of the script closes all files, also after an error or Control+C. A file that the script did not close gives no error for its last bytes.
- Close each file, or use `with`. A file that the script no longer uses stays open until the script ends, and keeps one of the 8 places. If the script opens the same file again to write, data can be lost without an error.
- Control+C also ends a read or a write that waits. The operation is not repeated.
- Close a file before you rename it. The error is 16 if it is open.
- `readline` and `for` read one byte at a time. For large files, `read` with a size is faster.

A device works if it needs only `read`, `write` and `seek`. The names of the nodes depend on the firmware.

| Device | In a script |
|---|---|
| `/devices/random/source` | `read(n)` gives random bytes |
| `/devices/compute/hasher` | Write the data, then `read(32)` gives its SHA-256 |
| `/devices/uart/<name>` | Read and write, with the speed that the firmware set |
| `/devices/adc/<name>` | `read(2)` gives one value of the first channel, low byte first |
| `/devices/dac/<name>`, `/devices/pwm/<name>` | Write 2 bytes: the value or the duty, low byte first |

`read()` without a size does not end for a device that always has data, so give the size. The devices below need a control operation first, which a script cannot send: GPIO lines (the direction), I2C buses (the address), sensors (the quantity), 1-Wire buses (the reset) and I2S (the start).

## Limits

- One script runs at a time. A second start ends with status 16 and `python: another script is running`.
- A script is not a service: a package cannot install it as one, and it cannot be a component of another application.
- Other tasks run between the steps of the script. One long operation in C, for example `sum(range(10000000))` or a sort of a large list, blocks all of them, also Control+C.
- The path of an imported file has at most 127 bytes.
- Without `big-integers`, an integer has 31 bits on a 32-bit processor. `time.time()` then does not exist.

[What Python a script can use](https://github.com/AlixANNERAUD/micropython_rust/blob/v0.3.0%2Bmicropython.1.29.0/documentation/reference/language.md) lists the parts of the language that are missing.

## Memory

The last argument of `python::mount` is the size of the heap in bytes, also for `python_application`. The program reserves the heap and a stack of 12 KiB (on a 32-bit processor) only while a script runs. If the board does not have this memory, the script does not start: `python: not enough memory`, with status 1.

| Board | Size of the heap |
|---|---:|
| With external RAM | 128 KiB |
| Without external RAM | 32 KiB |

The garbage collector is conservative: an old address on the stack can keep an object that the script does not use any more. A script that needs nearly the whole heap can thus stop with `MemoryError`, also if it ran before. With 32 KiB, this can happen to a script that makes a new array of 10,000 bytes again and again. Make such an array one time, and use it again.

## Cargo features

`import`, `sys`, `time` and `input()` are always there. The sizes are the code and the constants in the firmware of the WT32-SC01 Plus (ESP32-S3). They vary by up to 2 KB between builds. The program with the default features adds 111,048 bytes, and with all features except `files` 147,304 bytes.

| Feature | Adds | Flash memory |
|---|---|---:|
| `extended-language` (default) | Slices, f-strings, `%` for texts, `bytearray`, `async` and `:=` | 8,100 bytes |
| `big-integers` | Integers of each size, and `time.time()` | 6,004 bytes |
| `float` | Floating-point numbers with single precision | 7,556 bytes |
| `math` | The module `math`. It enables `float` | 15,444 bytes, with `float` |
| `json` | The modules `json` and `io` | 4,300 bytes |
| `extended-methods` | More methods, for example `str.splitlines` and `str.partition` | 2,956 bytes |
| `struct` | The module `struct`: binary data from and to `bytes` | 1,888 bytes |
| `collections` | The module `collections`: `namedtuple`, `deque` and `OrderedDict` | 2,116 bytes |
| `binascii` | The module `binascii`: hexadecimal, base 64 and CRC-32 | 1,356 bytes |
| `array` | The module `array`, and `memoryview` | 1,364 bytes, with `extended-language` |
| `files` | [Files and devices](#files-and-devices): `open` and the module `os` | 13,952 bytes |

`float` is not available on Cortex-M, and on RISC-V with floating-point registers (the target feature `f`, for example the ESP32-P4). The boards compile C code with Clang there, and a floating-point value can then be wrong after a Python exception ([micropython_rust#8](https://github.com/AlixANNERAUD/micropython_rust/issues/8)).

## License

MicroPython has the MIT license. The mathematical functions of `float` and `math` also have a notice of Sun Microsystems (SunPro) and the MIT license of musl. The file `NOTICE` of the crate `micropython-sys` has the texts. A firmware with this program must include them.

## Design decisions

- [0112. Run Python scripts with MicroPython as a program for administrators](../../documentation/decisions/0112-run-python-scripts-for-administrators.md)
- [0114. Let Python scripts open files and devices](../../documentation/decisions/0114-let-python-scripts-open-files.md)
