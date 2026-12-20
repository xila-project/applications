# File Manager

Enable the `file-actions` Cargo feature to rename and delete files and
directories.
Press and hold a row to open its actions. On a keypad or an encoder,
hold the select button.

- Rename accepts one name in the current folder. An existing item with
  that name prevents the operation.
- Delete asks for confirmation before removing an item and its contents.

## Limitations

- There is no progress indication and no cancellation.
- A recursive deletion can stop after it removes some entries.
