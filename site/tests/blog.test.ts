//! The blog: its drawing, its list of posts and its feed.

import assert from "node:assert/strict";
import { readdirSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { POSTS } from "../source/documents/catalogue.ts";
import { drawForkBands, edges, startTimes, WIDE } from "../source/figures/fork-bands.ts";
import { renderDocument } from "../source/markdown/render.ts";
import { renderBlog, renderFeed } from "../source/pages/blog.ts";
import { REPOSITORY_DIRECTORY, readRepositoryFile } from "../source/repository.ts";

const RENDERED = POSTS.map((post) => ({
  post,
  document: renderDocument(readRepositoryFile(post.source), post),
}));

test("Every post is in the list, the newest first", () => {
  const files = readdirSync(join(REPOSITORY_DIRECTORY, "docs/blog"));
  assert.deepEqual(
    files
      .filter((name) => name.endsWith(".md"))
      .map((name) => `docs/blog/${name}`)
      .sort(),
    POSTS.map(({ source }) => source).sort(),
  );
  const dates = POSTS.map(({ date }) => date);
  assert.deepEqual(dates, dates.toSorted().reverse());
  const list = renderBlog(RENDERED).content.text;
  for (const { document } of RENDERED) assert.ok(list.includes(document.title));
});

test("The feed has the absolute address and the date of each post", () => {
  const feed = renderFeed(RENDERED, "https://example.org/kiln/");
  for (const { path, date } of POSTS) {
    assert.ok(feed.includes(`<link href="https://example.org/kiln/${path}"/>`));
    assert.ok(feed.includes(`<updated>${date}T00:00:00Z</updated>`));
  }
});

test("The bands of the clones together are the band of the parent", () => {
  const bands = edges(10);
  assert.equal(bands.length, 10);
  for (const [index, { from, to }] of bands.entries()) {
    const next = bands[index + 1];
    if (next === undefined) continue;
    assert.equal(next.from - from, WIDE.band);
    assert.equal(next.to - to, WIDE.pitch);
  }
  // The split is symmetric.
  const [first, last] = [bands[0], bands.at(-1)];
  assert.equal((first?.from ?? 0) + (last?.from ?? 0), (first?.to ?? 0) + (last?.to ?? 0));
});

test("A fork names every clone as the command does, and gives it a command of its own", () => {
  const { text } = drawForkBands("agent", 10, {
    before: "One",
    after: "Ten",
    first: 3.2,
    last: 23.3,
  });
  const clones = [...text.matchAll(/<b>(agent-\d+)<\/b><code>([^<]+)</g)];
  assert.deepEqual(
    clones.map(([, name]) => name),
    Array.from({ length: 10 }, (_, index) => `agent-${index + 1}`),
  );
  assert.equal(new Set(clones.map(([, , command]) => command)).size, 10);
});

test("The first and the last clone appear at their measured times", () => {
  const times = startTimes({ before: "", after: "", first: 3.2, last: 23.3 }, 10);
  assert.equal(times.length, 10);
  assert.equal(times[0], 3.2);
  assert.ok(Math.abs((times[9] ?? 0) - 23.3) < 1e-9);
  assert.deepEqual(
    times,
    times.toSorted((a, b) => a - b),
  );
});
