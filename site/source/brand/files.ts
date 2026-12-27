//! The files of the logo in the repository.

import { drawAvatar, drawLogo, drawTabIcon, FACES, MARK, ORANGE, TONES } from "./logo.ts";
import { drawPng } from "./png.ts";

/** The part of an orange square that the mark fills. A circle around the mark fits into the square. */
const PART_OF_SQUARE = 0.56;

/** The files, with their paths in the repository. */
export function brandFiles(): Map<string, string | Buffer> {
  return new Map<string, string | Buffer>([
    // GitHub shows the README on white or on #0d1117. Orange letters are legible on both.
    ["docs/assets/logo.svg", `${drawLogo(ORANGE).text}\n`],
    ["docs/assets/avatar.svg", `${drawAvatar(MARK / PART_OF_SQUARE).text}\n`],
    ["docs/assets/avatar.png", drawSquare(1024)],
    ["site/assets/icon.svg", `${drawTabIcon().text}\n`],
    ["site/assets/icon.png", drawTransparent(64)],
    ["site/assets/icon-180.png", drawSquare(180)],
  ]);
}

/** Draws the mark in white on orange. */
function drawSquare(size: number): Buffer {
  return drawPng(size, shapesOf(size, PART_OF_SQUARE, "#ffffff"), ORANGE);
}

/** Draws the mark in its own tones, for the browsers without SVG icons. */
function drawTransparent(size: number): Buffer {
  return drawPng(size, shapesOf(size, MARK / 64));
}

/** Returns the faces in the middle of a square, in one colour or in their tones. */
function shapesOf(size: number, part: number, colour?: string) {
  const scale = (size * part) / MARK;
  const start = (size * (1 - part)) / 2;
  return FACES.map(({ tone, points }) => ({
    colour: colour ?? TONES[tone],
    points: points.map(([x, y]) => [start + x * scale, start + y * scale] as const),
  }));
}
