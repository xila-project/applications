# 0109. Run the localization tools of the locked Core revision

- Status: Superseded by [0110](0110-check-the-catalogs-with-the-library-command.md)
- Date: 2026-12-29
- Source: Recorded (https://github.com/xila-project/workspace/issues/21)
- Crates: all with a `locales/` directory
- Review trigger: a repository without a Core dependency needs the tools, or the quality job becomes too slow

## Context

This repository held copies of the catalog checker and of the translation extractor of Core. The copies were equal to the files of Core. A correction needed the same change twice. Core made the checker read the repository in the current directory, so that another repository can run it ([Core pull request 1473](https://github.com/xila-project/core/pull/1473)).

## Decision

- **Owner.** Core owns the checker, the extractor and their tests.
- **Revision.** `tools/localization/core.mjs` asks `cargo metadata --locked` for the directory of Core. The tools therefore have the revision of `Cargo.lock`, and no second pin exists.
- **Commands.** The commands do not change. The checker and the tests of this repository load the files of Core.
- **Tests.** The tests of the tools run from Core. The tests of the catalogs and of the extraction in this repository stay here.

## Impact on the design priorities

- RAM, flash memory and CPU time of a device: no change. No firmware file changes.
- Security and stability: the checks run code of the locked Core revision. The build already runs that code.
- Maintainability: the repository has one copy less of 527 lines of tools.

## Alternatives that were rejected

- A copy in the workspace, fetched by a pinned revision. It adds a second pin and a download step to each repository.
- A check that compares the copies, as for the LVGL header. It keeps the copies.
- A separate Git checkout of Core for the tools. It needs more code than `cargo metadata`, and it is a second copy of Core on the disk.

## Consequences

- The checks need Cargo and the locked dependencies. On a computer of a maintainer, `cargo metadata` with an empty Cargo home took 19 s and wrote 535 MB (2026-12-29). The quality job pays this.
- A change of the tools starts in Core. This repository gets it with its next update of Core.
- With a local override of Core, `cargo metadata --locked` fails if the override changes `Cargo.lock`.
