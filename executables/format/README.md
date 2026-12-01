# Format

The optional `storage-format` feature enables the native `format` command.
Firmware supplies the list of devices that the command can format.

Run `format DEVICE` as root or as a member of the administrator group. Use
the absolute device path. Type that path again when prompted to confirm
that all files on the device can be erased. Pass `--yes` to confirm from a
script.

On success, the command prints the path where it mounted the new LittleFS
file system. Close all open handles to the device and its file system if
the command reports that the resource is busy.
