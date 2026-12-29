#!/usr/bin/env node
// Run the catalog check of Core on the repository in the current directory.
import { importCore } from "./core.mjs";

await importCore("tools/localization/check.mjs");
