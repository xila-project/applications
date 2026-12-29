import assert from "node:assert/strict";
import { test } from "node:test";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { importCore } from "./core.mjs";

// The tests of the tools are in Core. They also run on the catalogs of Core.
await importCore("tools/localization/catalog.test.mjs");
const { flattenCatalog } = await importCore("tools/localization/catalog.mjs");

const ROOT = fileURLToPath(new URL("../../", import.meta.url));
const KEY = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+$/;

function findCatalogs(directory, results = []) {
  if (!existsSync(directory)) return results;
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (
      !entry.isDirectory() ||
      ["target", "node_modules", ".git"].includes(entry.name)
    )
      continue;
    const child = path.join(directory, entry.name);
    if (entry.name === "locales") {
      for (const file of readdirSync(child).filter((name) =>
        name.endsWith(".json"),
      )) {
        results.push(path.join(child, file));
      }
    } else {
      findCatalogs(child, results);
    }
  }
  return results;
}

function inflate(flat) {
  const nested = {};
  for (const [key, value] of Object.entries(flat)) {
    const segments = key.split(".");
    let node = nested;
    for (const segment of segments.slice(0, -1)) {
      node = node[segment] ??= {};
    }
    node[segments.at(-1)] = value;
  }
  return nested;
}

test("all application locale files are nested and round-trip without changing messages", () => {
  const catalogs = ["executables", "libraries"].flatMap((directory) =>
    findCatalogs(path.join(ROOT, directory)),
  );
  assert.ok(
    catalogs.length >= 80,
    "expected at least 10 application namespaces with 8 locales each",
  );
  const unconverted = new Set();
  for (const file of catalogs) {
    const nested = JSON.parse(readFileSync(file, "utf8"));
    const dotted = flattenCatalog(nested);
    if (Object.keys(dotted).length === 0) {
      // Bootsplash intentionally has eight empty catalogs and no translations.
      assert.match(file, /[/\\]libraries[/\\]bootsplash[/\\]locales[/\\]/);
      continue;
    }
    for (const [key, value] of Object.entries(dotted)) {
      assert.match(key, KEY, file + ": nonsemantic translation key");
      assert.equal(
        typeof value,
        "string",
        file + ": non-string translation: " + key,
      );
    }
    function visit(node) {
      for (const [key, value] of Object.entries(node)) {
        if (key.includes(".")) unconverted.add(path.relative(ROOT, file));
        if (value && typeof value === "object" && !Array.isArray(value))
          visit(value);
      }
    }
    visit(nested);
    if (!unconverted.has(path.relative(ROOT, file))) {
      assert.deepEqual(
        inflate(dotted),
        nested,
        file + ": catalog not lossless",
      );
    }
  }
  assert.deepEqual([...unconverted].sort(), [], "Remaining flat catalogs");
});

test("guest_ui_tests.json lists every guest test that reads a catalog", () => {
  const listPath = path.join(ROOT, "tools/localization/guest_ui_tests.json");
  assert.ok(existsSync(listPath), "missing tools/localization/guest_ui_tests.json");
  const listed = new Set(
    JSON.parse(readFileSync(listPath, "utf8")).map((entry) => entry.file),
  );
  const testsDirectory = path.join(ROOT, "executables/wasm/tests");
  const actual = readdirSync(testsDirectory)
    .filter((name) => name.endsWith(".rs"))
    .map((name) => ({
      file: `executables/wasm/tests/${name}`,
      source: readFileSync(path.join(testsDirectory, name), "utf8"),
    }))
    .filter(({ source }) => source.includes("localization::"))
    .map(({ file }) => file);
  assert.deepEqual([...listed].sort(), actual.sort());
});
