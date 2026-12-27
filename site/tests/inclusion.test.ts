//! Every document is either published or withheld on purpose.

import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { DECISIONS, PAGES } from "../source/documents/catalogue.ts";
import { UNPUBLISHED_DECISIONS, UNPUBLISHED_DOCUMENTS } from "../source/documents/inclusion.ts";
import { REPOSITORY_DIRECTORY } from "../source/repository.ts";

/** Returns the Markdown files in a directory of the repository. */
function documentsIn(directory: string): string[] {
  const names = readdirSync(join(REPOSITORY_DIRECTORY, directory));
  return names.filter((name) => name.endsWith(".md")).map((name) => `${directory}/${name}`);
}

test("Every document is published or withheld on purpose", () => {
  const pages = PAGES.map(({ source }) => source);
  const known = new Set([...pages, ...UNPUBLISHED_DOCUMENTS.map((name) => `docs/${name}`)]);
  assert.deepEqual(
    documentsIn("docs").filter((path) => !known.has(path)),
    [],
    "list these in catalogue.ts or inclusion.ts",
  );
});

test("Every decision record is published or withheld on purpose", () => {
  const known = new Set(DECISIONS.map((page) => page.source));
  const unlisted = documentsIn("docs/decisions").filter((path) => {
    const number = Number(path.slice("docs/decisions/".length).slice(0, 4));
    return !known.has(path) && !UNPUBLISHED_DECISIONS.includes(number);
  });
  assert.deepEqual(unlisted, [], "list these in inclusion.ts");
});
