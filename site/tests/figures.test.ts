//! The scales and the parts of the drawings.

import assert from "node:assert/strict";
import { test } from "node:test";
import { SNAPSHOT_PAUSE } from "../source/benchmarks/metric-names.ts";
import { HOSTS, readHostResults } from "../source/benchmarks/results.ts";
import { drawCloneSheets } from "../source/figures/clone-sheets.ts";
import { passes } from "../source/figures/copy-passes.ts";
import { drawDurations } from "../source/figures/durations.ts";
import { drawForkBands, edges, WIDE } from "../source/figures/fork-bands.ts";
import { drawLayerStack, LAYERS } from "../source/figures/layer-stack.ts";
import { wordmarkDots } from "../source/figures/vm-wordmark.ts";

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

test("Each pass of a copy has the pages that were written during the pass before it", () => {
  const copy = { pages: 10, writes: [[1, 4, 7], [2]] };
  assert.deepEqual(passes(copy), [
    { start: 0, pages: 10 },
    { start: 10, pages: 3 },
    { start: 13, pages: 1 },
  ]);
});

test("The length of a bar is the duration, as a share of the longest one", () => {
  for (const results of HOSTS.map(readHostResults)) {
    const measured = results.metric(SNAPSHOT_PAUSE).results;
    const medians = measured.map(({ estimate }) => estimate.median);
    const drawing = drawDurations(results, SNAPSHOT_PAUSE).text;
    const shares = [...drawing.matchAll(/--share:([\d.]+)/g)].map(([, share]) => Number(share));
    assert.equal(shares.length, measured.length);
    assert.equal(Math.max(...shares), 1);
    assert.equal(
      Math.min(...shares),
      Number((Math.min(...medians) / Math.max(...medians)).toFixed(4)),
    );
  }
});

test("Both drawings of the layers have every layer, and names for the VMs", () => {
  const [wide = "", narrow = ""] = drawLayerStack("agent", 4).text.split("</svg>");
  for (const layer of LAYERS) {
    assert.match(wide, new RegExp(`class="part ${layer}"`));
    assert.match(narrow, new RegExp(`class="part ${layer}"`));
  }
  assert.equal(wide.match(/class="name"/g)?.length, 5);
  assert.equal(narrow.match(/class="name"/g)?.length, 3);
});

test("The heights of the block and of the sheets have the same scale", () => {
  const memory = { parent: 200, clone: 10, clones: 2 };
  const drawings = drawCloneSheets(memory, "agent").text.split("</svg>").slice(0, 2);
  assert.equal(drawings.length, 2);
  for (const drawing of drawings) {
    const fronts = [
      ...drawing.matchAll(/class="front" d="M[\d.]+ ([\d.]+)L.*?L[\d.]+ ([\d.]+)Z"/g),
    ];
    const [block = 0, ...sheets] = fronts.map(([, lower, upper]) => Number(lower) - Number(upper));
    assert.equal(sheets.length, 2);
    for (const sheet of sheets) assert.ok(Math.abs(block / sheet - 20) < 0.3);
  }
});

test("The dots of the large word have the shapes of the logo", () => {
  const { dots, columns, rows } = wordmarkDots();
  const lines = Array.from({ length: rows }, () => Array.from({ length: columns }, () => " "));
  for (const [column, row] of dots) lines[row]?.splice(column, 1, "#");
  // A row through the dot of the i, and the row through the middle of the k.
  assert.equal(lines[0]?.join("").trimEnd(), "####                ####   ####");
  assert.equal(lines[14]?.join(""), "##########          ####   ####   ####     ####");
  // The arms of the k are symmetrical.
  assert.deepEqual(lines[7]?.slice(4, 17), lines[21]?.slice(4, 17));
});
