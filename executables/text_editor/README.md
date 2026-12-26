# Text Editor

Text Editor is a Xila WebAssembly application for creating and editing UTF-8 text files. It keeps a temporary working copy next to the selected file and reads or writes it through fixed-size buffers. The interface edits one UTF-8-safe page at a time, so memory use stays bounded as file size grows. The working copy needs free storage approximately equal to the source file and a writable parent directory.

![Text Editor with a short shopping list](screenshots/main.png)

Choose **Open** or **Save as** to choose a file in the system file browser.
**Folder** selects a directory and prepares a `new.txt` path there. Choose
**New** to create the document. Use **Previous** and **Next** to move through
4 KiB pages. A file that another program passes as the first argument, for
example the File Manager, opens at the start. If it does not open, Text Editor says why and uses the
default path. A path without a file stays the current path. **Save** replaces a
file only if the document came from it or was saved there. Otherwise it creates
the file, or opens **Save as** if the file exists. **Save** writes the working copy to the current path, which appears
in the file details. Cancelling the file browser keeps the document and path
unchanged. Text Editor rejects files with invalid UTF-8 or NUL bytes. A failed
save keeps the working copy available for retry.

Build and test the storage model with:

```sh
cargo test -p xila-text-editor
cargo build -p xila-text-editor --target wasm32-wasip1 --profile release-wasm
```

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
