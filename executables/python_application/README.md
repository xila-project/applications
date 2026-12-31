# Python applications

`python_application PROGRAM [ARGUMENTS]` starts the Python program of an installed package, with the interpreter of [`python`](../python/README.md). The shortcut of a [Python package](../package/README.md#python-packages) starts it. Mount `python_application::PythonApplicationExecutable` at `/applications/executables/python_application`, in the same firmware as `python`.

```sh
python_application /applications/bundles/example.xila.temperature/executables/temperature.py 20
```

- `import` finds the libraries of the package, which are in directories next to the program. Relative import paths resolve in the directory of the package.
- The arguments, the exit status, Control+C and the limits are those of `python`. One script runs at a time, also when two accounts start one.
- The crate selects no feature of the interpreter. The firmware selects them on `xila-python`.

## Access

Each account can start this program. `python` stays a program for root and the group `sudo`, because a script can have the rights of the firmware if it uses a fault of the interpreter. So `python_application` starts a file only if all of these are true:

- The path is `/applications/bundles/<package identifier>/executables/<name>.py`.
- Only root can write to the file and to each directory of the path, and no part of the path is a symbolic link.
- The file has the execute permission. The installer gives it only to the programs of packages with the rights of native code. A Python file in a WebAssembly package does not have it.

For each other file, it writes `python_application: not a Python program of an installed package` and ends with status 1.

An account controls the arguments and the input of the program. A program that gives them to `exec` or `eval` gives the rights of the firmware to each account.

## Design decisions

- [0112. Run Python scripts with MicroPython as a program for administrators](../../documentation/decisions/0112-run-python-scripts-for-administrators.md)
- [0113. Install Python applications and start them from each account](../../documentation/decisions/0113-install-python-applications.md)
