# 0107. Give `package` fixed exit statuses

- Status: Accepted
- Date: 2026-12-28
- Source: Recorded (https://github.com/xila-project/core/issues/1671)
- Crates: `xila-package-application`
- Review trigger: the installer gets typed errors, or a program must do a different thing for a problem that has the status 1

## Context

A program on a computer installs a package over the console of a device ([Core record 0469](https://github.com/xila-project/core/blob/main/documentation/decisions/0469-identify-a-board-and-sign-in-with-frames.md)). It starts `package` and gets its exit status. Each error had the status 1, so the program could only show the English text of the command. This text is for a person and can change.

## Decision

- **Statuses.** `package` has seven statuses for errors. The README of the crate has the table. A number exists only if the person does something else because of it.
- **Contract.** The numbers do not change after release 0.1. A later version can add a number, so a program treats a number that it does not know as 1.
- **Consent.** The status 7 is only for services that the administrator can accept with `--allow-services`. A capability or a service that the firmware does not support has the status 6, because no option helps.
- **Later versions.** A device of release 0.1 keeps its installer until an update of its firmware. A root, an index, an entry or a manifest of a later format, and a signature of a later suite, thus have the status 6. The signature of a later suite can be longer than each known signature, so a signature above the limit has the status 6 too.
- **Source of the status.** The installer gives its problems as texts, as in record 0100. One table maps a short part of a text to a status, and the first part that agrees counts. The text of a full storage is translated, so the code gets it from the error kind of Core.
- **Form of the messages.** A message about a file that must not be installed contains ` rejected: `. A message about a file that needs another device or firmware contains `not supported: `. A new message with one of these forms needs no line in the table.
- **Protection of the table.** Only the first line of a text counts. The registry writes the reason of a withdrawal, so this reason has its own line. Each part has a space, so the name of a package cannot select a status. An address cannot either: the installer refuses a redirect to an address with a space and does not write this address. A path of the package comes after the first line. The path of a local file and an option can select a status, but the person who starts the command writes them. The tests fail if a line of the table is missing. They compare the parts with the messages of the installer, with the errors of the package manager library and with commands that fail.
- **Trust.** The status is a hint for the person and does not permit anything. A wrong status cannot install a package. An error does not prove that nothing changed: the installer can put the package in place and then fail to give it its services. A program reads the origin record of the package to know the installed version.
- **Recovery.** `package recover` ends with an error if it did not recover the services of a package. The other commands only report this problem, so that a removal can free space.

## Impact on the design priorities

- RAM: no static RAM.
- Flash memory: 200 bytes for `thumbv7em-none-eabihf`, measured with the size probe (`installer`: 301,972 bytes before, 302,172 after). With `package-services` it is 448 bytes (317,916 to 318,364). With `fleet-report` it is 48 bytes (332,892 to 332,940). The table needs more flash memory, and the messages about a damaged archive share one text.
- CPU time: one search in the text of a problem, only after an error.
- Security: no check changes.

## Alternatives that were rejected

- Typed errors in the installer. Each function of the installation gives a `String`. A type with a status changes all of them, and each conversion of an error copies one more value.
- The table of record 0100. It has the words of the report to a fleet, which make other groups. It is also in another Cargo feature.
- A table of pointers to the constants of the installer. The compiler cannot share the parts that `format!` completes. It needed 144 bytes more than one text with short parts.
- A machine-readable output, for example JSON. It needs an encoder, and other lines can come on the same console.

## Consequences

- A person who changes a message of the installer must keep its part, or change the table. The tests fail otherwise.
- A damaged archive has one text for each kind of damage. The text does not name the wrong block.
- A key of a later suite in the root, in a registry entry or in the record of the installed package has the status 6, because an update of the firmware helps. A damaged key in a file of the registry has the status 5, and in the record the status 1.
- `upgrade --all` ends with 1 if one package fails, because the packages can have different problems.
