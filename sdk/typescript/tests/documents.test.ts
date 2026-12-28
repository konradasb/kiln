import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

import { generate } from "../generate.js";

const PACKAGE = join(import.meta.dirname, "../..");
const REPOSITORY = join(PACKAGE, "../..");

test("the generated files are up to date", () => {
  for (const [path, content] of Object.entries(generate(REPOSITORY))) {
    const isEqual = readFileSync(join(PACKAGE, path), "utf8") === content;
    assert(isEqual, `${path} is stale: run npm run generate in sdk/typescript`);
  }
});

test("every public document is exported", () => {
  // Only the package itself sends and receives these.
  const internal =
    /^(Add|Create|Incremental|MemorySource|MergeUnlistedLayers|MigrateVm|New|OverlayFiles|PassedFile|ReclaimedMemory|Record|Saved(Vm|Memory)|Streamed|UseMergedLayer|VmList)/;
  const index = readFileSync(join(PACKAGE, "src/index.ts"), "utf8");
  const openapi = JSON.parse(readFileSync(join(REPOSITORY, "docs/openapi.json"), "utf8"));
  const names = Object.keys(openapi.components.schemas);
  const missing = names.filter((name) => !new RegExp(`\\b${name}\\b`).test(index));
  assert.deepEqual(
    missing.filter((name) => !internal.test(name)),
    [],
  );
});
