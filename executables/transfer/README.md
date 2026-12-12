# Console file transfer

The `development_transfer` Cargo feature builds the `transfer` executable.
It is off by default. A board must enable the feature and mount
`TransferExecutable` at `/applications/executables/transfer` to offer the
command.

The responder uses version 2 of the Xila console protocol and advertises the
file transfer service. Log in to the device console before starting
`xila device` from the host.
Run `sudo transfer enable` on the device to allow sessions. The command creates
`/configuration/system/device_transfer_enabled`. This marker must be a regular
file owned by root, with no group or other write permission. Its parent
directories must belong to root and allow writes only by root or the root
group. A fresh image has no marker. Run `sudo transfer disable` to block new
sessions or `transfer status` to check the current setting.

The device uses the logged-in user's file system permissions. Write, remove
and run also require both the responder task and the invoking task to be root
or members of the `sudo` group. Use absolute device paths for file operations.
The run command also accepts a name from `/applications/executables`.

The responder reserves the `.transfer` suffix for staging. It writes each
upload to an exclusive temporary file in the destination directory. After
the size and SHA-256 digest checks pass, Core replaces the destination in one
rename. If a reset leaves a staging entry behind, verify that no session is
writing to that destination. Remove the entry with `rm /path/to/file.transfer`
in the device shell, then retry the upload.

See [decision record 0031](../../documentation/decisions/0031-recover-interrupted-device-transfers.md)
for the recovery policy.
