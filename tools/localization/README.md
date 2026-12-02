# Localization catalogs

Applications keep nested JSON catalogs in each executable's `locales/` directory. Use stable dotted lowercase snake_case identifiers and keep each executable namespace separate.

Add the key to `en.json`, use it in a Rust translation macro, and add the same key to every locale in the same pull request. Preserve placeholders and CLDR plural categories. Keep nested object order stable.

Run `mise run localization:lint` and `node --test translation.extractor.test.mjs tools/localization/catalog.test.mjs`. The checker validates source references, unused keys, locale parity, placeholders, JSON structure, and plural categories. Crate metadata uses strict translation checks, so missing translations fail CI. Add intentional unused keys to a mapping file `allow_unused` list.

Descriptions and translator context are not stored in these catalogs. Put context for an ambiguous key in the pull request description. Historical server descriptions are not available in this repository.
