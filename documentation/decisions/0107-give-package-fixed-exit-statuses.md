# 0107. Give `package` fixed exit statuses

- Status: Proposed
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
- **Source of the status.** The installer gives its problems as texts, as in record 0100. One table maps a short part of a text to a status, and the first part that agrees counts. The text of a full storage is translated, so the code gets it from the error kind of Core.
- **Protection of the table.** Each part has a space, so the name of a package cannot select a status. The tests compare the parts with the constants of the installer, with the errors of the package manager library and with commands that fail.
- **Trust.** The status is a hint for the person and does not permit anything. A wrong status cannot install a package, because the installation already failed.

## Impact on the design priorities

- RAM: no static RAM.
- Flash memory: 480 bytes for `thumbv7em-none-eabihf`, measured with the size probe (`installer`: 301,972 bytes before, 302,452 after). With `package-services` it is 480 bytes (317,916 to 318,396), and with `fleet-report` 424 bytes (332,892 to 333,316).
- CPU time: one search in the text of a problem, only after an error.
- Security: no check changes.

## Alternatives that were rejected

- Typed errors in the installer. Each function of the installation gives a `String`. A type with a status changes all of them, and each conversion of an error copies one more value.
- The table of record 0100. It has the words of the report to a fleet, which make other groups. It is also in another Cargo feature.
- A table of pointers to the constants of the installer. The compiler cannot share the parts that `format!` completes. It needed 144 bytes more than one text with short parts.
- A machine-readable output, for example JSON. It needs an encoder, and other lines can come on the same console.

## Consequences

- A person who changes a message of the installer must keep its part, or change the table. The tests fail otherwise.
- `upgrade --all` ends with 1 if one package fails, because the packages can have different problems.
