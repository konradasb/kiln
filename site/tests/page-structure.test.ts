//! The pages of the documentation have the same order of sections, so that a reader finds a limit or
//! a request at the same place on each of them.

import assert from "node:assert/strict";
import { test } from "node:test";
import { marked } from "marked";
import { NAVIGATION } from "../source/documents/catalogue.ts";
import { readRepositoryFile } from "../source/repository.ts";

/** The common sections. The subjects of a page come before them. */
const LAST_SECTIONS = [
  "Performance",
  "Failures",
  "Limits",
  "Security",
  "API",
  "Protocol",
  "Internals",
];

/** Pages that describe no feature of Kiln. */
const EXCEPTIONS: readonly string[] = ["docs/guest-distributions.md"];

const FEATURE_PAGES = NAVIGATION.filter(({ title }) => title === "Virtual machines")
  .flatMap(({ pages }) => pages)
  .filter(({ source }) => !EXCEPTIONS.includes(source));

for (const { source, label } of FEATURE_PAGES) {
  test(`${label}: the example comes first, and the last sections have the common order`, () => {
    const tokens = marked.lexer(readRepositoryFile(source));
    const firstSection = tokens.findIndex((token) => token.type === "heading" && token.depth === 2);
    const example = tokens.findIndex(({ type }) => type === "code");
    assert.ok(example !== -1 && example < firstSection, "no example before the first section");

    const titles = tokens.flatMap((token) =>
      token.type === "heading" && token.depth === 2 ? [String(token.text)] : [],
    );
    assert.equal(titles.at(-1), "Internals");
    assert.ok(titles.indexOf("Configuration") <= 0, "the configuration is not the first section");
    const first = titles.findIndex((title) => LAST_SECTIONS.includes(title));
    const last = titles.slice(first);
    const expected = LAST_SECTIONS.filter((title) => last.includes(title));
    assert.deepEqual(last, expected);
  });
}
