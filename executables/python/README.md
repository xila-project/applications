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

A script opens the files of its modules with the rights of the account that runs it. Members of `sudo` do not need the command `sudo`.

## Limits

- One script runs at a time. A second start ends with status 16 and `python: another script is running`.
- There is no `open()`. A script cannot read or write files, except its modules.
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

`import`, `sys`, `time` and `input()` are always there. The sizes are the code and the constants in the firmware of the WT32-SC01 Plus (ESP32-S3). They vary by up to 2 KB between builds. The program with the default features adds 111,048 bytes, and with all features 147,304 bytes.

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

`float` is not available on Cortex-M, and on RISC-V with floating-point registers (the target feature `f`, for example the ESP32-P4). The boards compile C code with Clang there, and a floating-point value can then be wrong after a Python exception ([micropython_rust#8](https://github.com/AlixANNERAUD/micropython_rust/issues/8)).

## License

MicroPython has the MIT license. The mathematical functions of `float` and `math` also have a notice of Sun Microsystems (SunPro) and the MIT license of musl. The file `NOTICE` of the crate `micropython-sys` has the texts. A firmware with this program must include them.

## Design decisions

- [0112. Run Python scripts with MicroPython as a program for administrators](../../documentation/decisions/0112-run-python-scripts-for-administrators.md)
