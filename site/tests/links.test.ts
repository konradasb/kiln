//! Addresses, and the links of the Markdown files.

import assert from "node:assert/strict";
import { test } from "node:test";
import { relativeAddress } from "../source/addresses.ts";
import { type DocumentPage, PAGES } from "../source/documents/catalogue.ts";
import { isWithheld } from "../source/documents/inclusion.ts";
import { labelOfFile, resolveLink } from "../source/documents/links.ts";

function pageOf(source: string): DocumentPage {
  const page = PAGES.find((one) => one.source === source);
  assert.ok(page, `${source} is not in the navigation`);
  return page;
}

test("Addresses are relative to the directory of the page", () => {
  assert.equal(relativeAddress("", "docs/forks/"), "docs/forks/");
  assert.equal(relativeAddress("docs/forks/", ""), "../../");
  assert.equal(relativeAddress("docs/forks/", "docs/disks/#overlays"), "../disks/#overlays");
  assert.equal(relativeAddress("docs/forks/", "docs/forks/#api"), "#api");
  assert.equal(relativeAddress("docs/forks/", "assets/icon.svg"), "../../assets/icon.svg");
});

test("A link to a published file leads to its page", () => {
  const target = resolveLink("snapshots.md#restore", pageOf("docs/forks.md"));
  assert.deepEqual(target, { kind: "internal", address: "../snapshots/#restore" });
});

test("A link to source code leads to GitHub", () => {
  const target = resolveLink("../crates/kiln-vmm", pageOf("docs/forks.md"));
  const address = "https://github.com/konradasb/kiln/tree/main/crates/kiln-vmm";
  assert.deepEqual(target, { kind: "external", address });
});

test("A link to an unpublished document leads nowhere", () => {
  assert.deepEqual(resolveLink("MISSION.md", pageOf("docs/forks.md")), { kind: "none" });
  assert.ok(isWithheld("docs/lab"));
  assert.ok(isWithheld("docs/decisions/0001-any-title.md"));
  assert.ok(!isWithheld("docs/decisions/0002-any-title.md"));
});

test("A link with the name of a file gets the label of its page", () => {
  const page = pageOf("docs/forks.md");
  assert.equal(labelOfFile("errors.md", "errors.md#any", page), "Error codes");
  assert.equal(labelOfFile("the errors", "errors.md", page), undefined);
  assert.equal(labelOfFile("SECURITY.md", "../SECURITY.md", page), undefined);
});

test("A link to a missing file is an error", () => {
  assert.throws(() => resolveLink("missing.md", pageOf("docs/forks.md")), /does not exist/);
});
