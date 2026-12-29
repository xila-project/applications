# 0110. Check the catalogs with the command of the localization library

- Status: Accepted
- Date: 2026-12-30
- Source: Recorded
- Crates: all with a `locales/` directory
- Review trigger: the command cannot express a rule that the catalogs need

## Context

This repository ran the catalog checker and the translation extractor of Core, from the locked Core revision ([0109](0109-run-the-localization-tools-of-core.md)). It also kept one migration map for each crate, a list of guest tests and tests of the catalogs. The checker read only the crates that had a map. The library that compiles the catalogs now has a checker, `cargo i18n check`, which reads calls, catalogs and plural rules with the same code as the macros.

## Decision

- Check the catalogs with `cargo i18n check`, at the exact version of the `embedded-i18n` crate.
- Remove the scripts, the maps and the list of guest tests. A guest test that reads a key which its catalog does not have fails when it runs.
- Add a missing rule to the library, not to a script here.

## Impact on the design priorities

- RAM, flash memory and CPU time of a device: the unused catalog entries go away. The size was not measured.
- Maintainability: the repository has no localization script. The check needs no dependency download.

## Alternatives that were rejected

- Keep the scripts of Core. A second parser of `t!` calls and a second table of plural categories can disagree with the macros, and each new crate needs a map.
- Check the JSON layout with Prettier only. The command checks its own layout with no more configuration.

## Consequences

- A rule change needs a release of the library.
- The canonical layout sorts the keys.
- The command checks each workspace crate that depends on `embedded-i18n`. No list of crates exists.
- The command does not count the catalog files. A policy test checks that each `locales/` directory holds the same file names.
