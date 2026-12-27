//! The index of the documentation: `docs/README.md` and the navigation have the same structure.

import assert from "node:assert/strict";
import { posix } from "node:path";
import { test } from "node:test";
import { INDEX, NAVIGATION } from "../source/documents/catalogue.ts";
import { resolveLink } from "../source/documents/links.ts";
import { readRepositoryFile } from "../source/repository.ts";

/** A group that only GitHub shows as a part of the documentation. */
const CONTRIBUTING = "Contributing";

interface Entry {
  group: string;
  label: string;
  path: string;
}

function entriesOfIndex(): Entry[] {
  let group = "";
  const entries: Entry[] = [];
  for (const line of readRepositoryFile(INDEX.source).split("\n")) {
    group = /^## (.+)$/.exec(line)?.[1] ?? group;
    const [, label, address] = /^\| \[([^\]]+)\]\(([^)]+)\) \|/.exec(line) ?? [];
    if (label === undefined || address === undefined || group === CONTRIBUTING) continue;
    const target = resolveLink(address, INDEX);
    assert.ok(target.kind === "internal", `${address} is not a page`);
    const path = posix.join(INDEX.path, target.address).replace(/#.*$/, "");
    entries.push({ group, label, path });
  }
  return entries;
}

test("The index lists the pages of the navigation, in the same order", () => {
  const navigation = NAVIGATION.flatMap(({ title, pages }) =>
    pages
      .filter((page) => page !== INDEX)
      .map(({ label, path }) => ({ group: title, label, path })),
  );
  assert.deepEqual(entriesOfIndex(), navigation);
});
