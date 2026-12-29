// Core owns the localization tools. This repository runs the copy of the Core
// revision that Cargo resolves, which is the revision of Cargo.lock.
import { execFileSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const manifest = fileURLToPath(new URL("../../Cargo.toml", import.meta.url));
const { packages } = JSON.parse(
  execFileSync(
    "cargo",
    ["metadata", "--locked", "--format-version", "1", "--manifest-path", manifest],
    { encoding: "utf8", maxBuffer: 1 << 26 },
  ),
);
const core = packages.find(({ name }) => name === "xila");
if (!core) throw Error("Cargo resolves no package `xila` of Core");
// The package `xila` is in the directory `core` of the Core repository.
const root = path.resolve(path.dirname(core.manifest_path), "..");

/** Import a module of the Core repository, by its path in that repository. */
export const importCore = (file) =>
  import(pathToFileURL(path.join(root, file)).href);
