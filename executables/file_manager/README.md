# File Manager

Enable the `file-actions` Cargo feature to manage files and directories.
Press and hold a row to open its actions. On a keypad or an encoder,
hold the select button.

- Rename accepts one name in the current folder. An existing item with
  that name prevents the operation.
- Delete asks for confirmation before removing an item and its contents.
- Transfer opens the destination picker for a copy or a move. An
  existing item at the destination prevents the operation.

A copy keeps the permissions of files and directories. The copies belong
to the current user.

The File Manager does not copy symbolic links, to save flash memory. A
copy, or a move to another file system, of an item that contains a link
fails with an unsupported operation error. A move within one file system
keeps links.

A deletion, a copy or a move that takes more than a quarter of a second
shows a dialog with a **Cancel** button. The button, or the close button of
the window, stops the operation:

- A cancelled copy or move removes what it created. The source stays
  complete.
- A cancelled deletion keeps the items that it did not delete yet. Deleted
  items stay deleted.
- A move to another file system deletes the source only after the complete
  copy. A cancellation during that deletion keeps the complete copy and the
  rest of the source.

The window closes after the File Manager removes an incomplete copy.

The File Manager removes a failed copy. It removes an incomplete file
first. If it cannot remove all of the copy, for example below a read-only
directory, a dialog tells you that part of the copy remains.

A move within one file system uses rename. A move across file systems
copies, then removes the source. If the source cannot be removed
completely, a dialog tells you that the copy is complete. A directory
that contains a mount point cannot be moved.

## Limitations

- The dialog does not show how much of the operation is done.
- A power loss during a copy can leave an incomplete destination. The
  source stays complete.
- A recursive deletion can stop after it removes some entries.
- The destination needs a file system that resolves directories without
  following links out of them, such as LittleFS or the memory file
  system.
