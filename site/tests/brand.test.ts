//! The files of the logo, and the contrast of its colours.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { brandFiles } from "../source/brand/files.ts";
import { FACES, ORANGE, TAB_TONES, TONES } from "../source/brand/logo.ts";
import { pixelsOf } from "../source/brand/png.ts";
import { REPOSITORY_DIRECTORY } from "../source/repository.ts";

test("The files of the logo are up to date", () => {
  for (const [path, expected] of brandFiles()) {
    const actual = readFileSync(join(REPOSITORY_DIRECTORY, path));
    // The compression depends on the version of zlib, but the pixels do not.
    const isCurrent =
      typeof expected === "string"
        ? actual.toString() === expected
        : pixelsOf(actual).equals(pixelsOf(expected));
    assert.ok(isCurrent, `${path} is out of date: run "npm run brand" in site/`);
  }
});

test("The walls and the gaps of the mark are whole pixels at 16 pixels", () => {
  // The mitre is the only part with other coordinates.
  const straight = FACES.flatMap(({ points }) => points.flat()).filter((value) => value % 4 !== 0);
  assert.deepEqual(straight, [38, 26, 18, 30, 54, 42, 2, 14]);
});

test("The colours are visible on the backgrounds of GitHub and on tabs", () => {
  const [white, darkPage, darkTab] = ["#ffffff", "#0d1117", "#3c3c3c"];
  for (const background of [white, darkPage]) assert.ok(contrast(ORANGE, background) > 3.9);
  for (const tone of Object.values(TONES)) assert.ok(contrast(tone, darkPage) >= 3, tone);
  for (const tone of Object.values(TAB_TONES.light)) assert.ok(contrast(tone, white) >= 3, tone);
  for (const tone of Object.values(TAB_TONES.dark)) assert.ok(contrast(tone, darkTab) >= 3, tone);
});

/** Returns the contrast of two colours, as WCAG defines it. */
function contrast(first: string, second: string): number {
  const [low = 0, high = 0] = [first, second].map(luminance).sort((a, b) => a - b);
  return (high + 0.05) / (low + 0.05);
}

function luminance(colour: string): number {
  const [red = 0, green = 0, blue = 0] = [1, 3, 5].map((start) => {
    const value = Number.parseInt(colour.slice(start, start + 2), 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}
