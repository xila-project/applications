# Localization catalogs

Applications keep nested JSON catalogs in each executable's `locales/` directory. Use stable dotted lowercase snake_case identifiers and keep each executable namespace separate.

Add the key to `en.json`, use it in a Rust translation macro, and add the same key to every locale in the same pull request. Preserve placeholders and CLDR plural categories. Keep nested object order stable.

Core owns the checker, the translation extractor and their tests. `core.mjs` loads them from the Core revision that Cargo resolves. Change them in Core, then update the Core revision in `Cargo.lock`. The checks therefore need Cargo and the locked dependencies. The first run downloads them.

Run `mise run localization:lint` and `node --test translation.extractor.test.mjs tools/localization/catalog.test.mjs`. The checker validates source references, unused keys, locale parity, placeholders, JSON structure, and plural categories. A plural message is a source key with more than one CLDR category sibling. Each locale must contain exactly the required categories from `embedded-i18n-macros` 0.2.0. The `{count}` placeholder must match the English `other` form. A translation may omit `{count}` when its grammar supplies the number, but it must keep every other placeholder and cannot rename it. A key such as `errors.other` remains an ordinary key when its parent is not a plural message. Crate metadata uses strict translation checks, so missing translations fail CI. Add intentional unused keys to a mapping file `allow_unused` list.

Descriptions and translator context are not stored in these catalogs. Put context for an ambiguous key in the pull request description. Historical server descriptions are not available in this repository.
