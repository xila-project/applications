# 0097. List the file types of an application in its shortcut

- Status: Proposed
- Date: 2026-12-26
- Source: [Issue 531](https://github.com/xila-project/applications/issues/531)
- Crates: `xila-shell-shortcut`, `xila-graphical-shell`
- Review trigger: A device has so many shortcuts that the search is slow, a user wants a permanent choice of application for a type, or a type cannot be told from its extension.

## Context

A tap on a file in the File Manager only selects it. An installed package must be able to say which files it opens.

## Decision

A shortcut has the optional member `file_extensions`. The File Manager reads the installed shortcuts when the user opens a file.

- **No table.** No service and no resident list of types exists. Only the shortcuts that accept the file are in memory, for the time of the choice.
- **Shared reader.** The crate `xila-shell-shortcut` in `libraries/shell_shortcut` holds the reader of the graphical shell and the search. The File Manager does not depend on the graphical shell.
- **No new permission.** A shortcut of a package starts only a program of its own bundle. A file type does not change this rule.
- **One argument.** The absolute path is one argument after the arguments of the shortcut, so no program reads it as an option. The WebAssembly runner gets `--` before it if the shortcut has none.
- **Damaged shortcut.** A shortcut that the reader cannot use is ignored.
- **Origin.** The search gives the identifier of the package that owns each shortcut, so that a caller can tell two equal names apart.
- **Optional.** The Cargo feature `file-types` of `xila-shell-shortcut` holds the member and the search. It is off by default.

## Alternatives that were rejected

- A fixed table in the File Manager. An installed package cannot add a type.
- A registry service. It costs more code and RAM than the need.
- A separate file in the bundle. The shortcut already names the program and the label to show.

## Impact on the design priorities

- RAM: no static data. The search holds one buffer of at most 2 KB and the matching shortcuts.
- Flash memory: the reader gets one more member, and the File Manager gets the search. The pull requests give the measured sizes.
- CPU time: each opening of a file reads each installed shortcut one time.
- Security: a package can offer itself for a type. The program then reads the file that the user selected, with the permissions of the user, as it can without the type.

## Limits

- A package can choose any name for its shortcut, also the name of another application. Nothing verifies the name. A question that shows only names does not tell them apart.
- The extension is the type. The content of the file is not read.
- The user cannot store a choice of application.
- Running a `.wasm` file and installing an `.xpk` archive are not file types. A `.wasm` file outside a package has no integrity check and needs the developer mode of the runner. An archive needs an approval, which a file type cannot give.
