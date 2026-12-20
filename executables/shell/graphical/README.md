# Graphical Shell

When the device has no account, the login screen asks for a user name, a
password, and a password confirmation. Select **Create account** to create the
first account. The Shell starts the session after the account is created.

Devices seeded with an account without a password keep the first-password form
until the account receives a password.

## First boot assistant

With the `first-boot-assistant` Cargo feature, the Shell opens an assistant for
Wi-Fi and the time zone at the login of an account in the `sudo` group, until
the user closes the assistant once. The first account is in that group. The session
starts when the assistant closes. See the
[Settings README](../../settings/README.md#first-boot-assistant).

## Design decisions

- [0034. Release the graphics lock before an await that can suspend](../../../documentation/decisions/0034-release-the-graphics-lock-before-a-suspension.md)
- [0052. Run a first boot assistant after the first account](../../../documentation/decisions/0052-run-a-first-boot-assistant-after-the-first-account.md)
