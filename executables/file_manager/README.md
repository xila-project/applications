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
shows a dialog with a **Cancel** button. The dialog shows the number of
complete items and, for a copy, the copied size. The numbers never go back
during one stage. The button, or the close button of the window, stops the
operation. After the button, a dialog tells you what stays. After the close
button, the File Manager ends without a dialog. If the operation ends before
it sees the cancel, it is complete, and no dialog opens for a copy or a move.

After the deletion of a directory with content, a dialog shows the number of
deleted items. A deletion that stops after it deleted an item shows this
number too.

## What stays after an operation stops

| Operation | Cancel | Error or full disk | Power loss |
| --- | --- | --- | --- |
| Copy | The complete source. No copy. | The complete source. No copy. | The complete source and an incomplete copy. |
| Move to another file system, during the copy | The complete source. No copy. | The complete source. No copy. | The complete source and an incomplete copy. |
| Move to another file system, during the removal of the source | The complete copy and the rest of the source. | The complete copy and the rest of the source. | The complete copy and the rest of the source. |
| Deletion | The items that were not deleted yet. | The items that were not deleted yet. | The items that were not deleted yet. |

- A move to another file system deletes the source only after the complete
  copy. It flushes and closes each file of the copy first.
- The File Manager removes the incomplete copy itself, the incomplete file
  first. If it cannot remove all of the copy, for example below a read-only
  directory, a dialog tells you that part of the copy remains.
- The window closes after the File Manager removes an incomplete copy.
- After a power loss during a copy, the incomplete copy has the name of the
  source. Its last file can be empty or too short.
- After a power loss during a move, **do not delete the destination before you
  compare it with the source**: it can hold the only complete data. If the
  destination has an item that the source does not have, the destination is
  complete. Keep it, and delete the rest of the source. If the source has
  every item, the source is complete.
- A restart empties `/temporary` and each memory file system. After a power
  loss during a move to such a place, the items that were already removed
  from the source are lost.

A move within one file system uses rename. A move across file systems
copies, then removes the source. If the source cannot be removed
completely, a dialog tells you that the copy is complete. A directory
that contains a mount point cannot be moved.

## Open a file

Enable the `open-file` Cargo feature to open a file with a tap, or with the
select button.

The File Manager reads the installed shortcuts at each tap and keeps no list
of types. An application accepts a file when the `file_extensions` of its
shortcut lists the extension. See
[Shell shortcuts](../../documentation/shell-shortcuts.md#file-types).

- One application accepts the type: it starts. If a package owns it, a dialog
  asks first. It does not ask again after you chose the application for this
  type.
- More than one: a dialog asks which one. With more than two, **More** shows
  the next one.
- None: a message tells you that no application opens this type.

The question shows the package identifier of each application before its
name, because a package can choose any name. A shortcut that no package owns
has none, and only root writes such a shortcut. The applications of Xila are
packages too: the prefix `dev.xila.*` is not verified, and each configured
repository can supply a package that uses it, with a valid signature.

The File Manager records a choice as an empty file, `<package>+<extension>`,
in its configuration directory in your home directory. The choice stays after
you remove the package.

A program that stops just after its start shows no message. "The application
did not start" appears only when its command cannot start.

The File Manager does not run a `.wasm` file and does not install an `.xpk`
archive. A `.wasm` file outside a package has no integrity check. An archive
needs an approval of its package, which a file type cannot give.

## Limitations

- The dialog does not show the total number of items or the total size.
  A total needs one more read of the complete tree before the operation.
- The destination needs a file system that resolves directories without
  following links out of them, such as LittleFS or the memory file
  system.
