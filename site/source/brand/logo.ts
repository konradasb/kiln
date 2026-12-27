//! The logo: a guest, and around it the walls of its process and of the host. Each boundary has a gap.
//!
//! This module is the only source of the mark and the letters. `npm run brand` writes the files, and
//! a test compares them. The README of the site describes the construction.

import { html, Markup } from "../html.ts";

/** A corner of a polygon. */
export type Point = readonly [number, number];

/** The guest, the walls in the light, and the walls in the shade. */
export type Tone = "guest" | "lit" | "shaded";

/** A colour for each tone. */
export type Tones = Readonly<Record<Tone, string>>;

/** The orange of Kiln. */
export const ORANGE = "#db5518";

/** The tones of the logo. */
export const TONES: Tones = { guest: ORANGE, lit: "#f28b50", shaded: "#b23f0b" };

/** The tones on a tab of a browser. At 16 pixels, each needs a contrast of 3:1 with the tab. */
export const TAB_TONES: Readonly<Record<"light" | "dark", Tones>> = {
  light: { guest: "#d04c11", lit: "#e5722f", shaded: "#a83a09" },
  dark: { guest: "#f27a3e", lit: "#ffb088", shaded: "#e0602a" },
};

/** The size of the mark. Its grid has 4 units: a wall has 12, a gap 4, and the guest 24. */
export const MARK = 56;

/** The faces of the mark. */
export const FACES: readonly { tone: Tone; points: readonly Point[] }[] = [
  { tone: "guest", points: rectangle(0, 32, 24, 24) },
  { tone: "lit", points: corners(0, 16, 38, 16, 26, 28, 0, 28) },
  { tone: "shaded", points: corners(40, 18, 40, 56, 28, 56, 28, 30) },
  { tone: "lit", points: corners(0, 0, 54, 0, 42, 12, 0, 12) },
  { tone: "shaded", points: corners(56, 2, 56, 56, 44, 56, 44, 14) },
];

/** The width of the logo, which is as high as the mark. */
export const LOGO_WIDTH = 166;

/** The word "kiln". Its strokes are as wide as two units of the grid. */
export const LETTERS: readonly (readonly Point[])[] = [
  rectangle(72, 12, 8, 44),
  corners(80, 41, 95, 26, 106, 26, 91, 41, 106, 56, 95, 56),
  rectangle(112, 26, 8, 30),
  rectangle(112, 12, 8, 8),
  rectangle(126, 12, 8, 44),
  corners(140, 26, 166, 26, 166, 56, 158, 56, 158, 34, 148, 34, 148, 56, 140, 56),
];

/** Returns the logo with the letters in a colour. */
export function drawLogo(letters: string): Markup {
  return html`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${LOGO_WIDTH} ${MARK}" width="${LOGO_WIDTH}" height="${MARK}">${drawFaces(TONES)}<path fill="${letters}" d="${LETTERS.map(pathOf).join("")}"/></svg>`;
}

/** Returns the mark without the letters. */
export function drawMark(): Markup {
  return html`<svg viewBox="0 0 ${MARK} ${MARK}" aria-hidden="true">${drawFaces(TONES)}</svg>`;
}

/** Returns the icon for tabs, whose tones follow the mode of the browser. */
export function drawTabIcon(): Markup {
  const rules = (tones: Tones) =>
    Object.entries(tones)
      .map(([tone, colour]) => `.${tone}{fill:${colour}}`)
      .join("");
  const styles = `${rules(TAB_TONES.light)}@media(prefers-color-scheme:dark){${rules(TAB_TONES.dark)}}`;
  const faces = FACES.map(
    ({ tone, points }) => html`<path class="${tone}" d="${pathOf(points)}"/>`,
  );
  return html`<svg xmlns="http://www.w3.org/2000/svg" viewBox="-4 -4 64 64"><style>${new Markup(styles)}</style>${faces}</svg>`;
}

/** Returns the mark in white on an orange square. `size` is that of the square in units. */
export function drawAvatar(size: number): Markup {
  const start = (MARK - size) / 2;
  const white: Tones = { guest: "#fff", lit: "#fff", shaded: "#fff" };
  return html`<svg xmlns="http://www.w3.org/2000/svg" viewBox="${start} ${start} ${size} ${size}"><path fill="${ORANGE}" d="M${start} ${start}h${size}v${size}h-${size}Z"/>${drawFaces(white)}</svg>`;
}

function drawFaces(tones: Tones): Markup {
  return html`${FACES.map(({ tone, points }) => html`<path fill="${tones[tone]}" d="${pathOf(points)}"/>`)}`;
}

function pathOf(points: readonly Point[]): string {
  return `M${points.map(([x, y]) => `${x} ${y}`).join("L")}Z`;
}

function rectangle(x: number, y: number, width: number, height: number): Point[] {
  return corners(x, y, x + width, y, x + width, y + height, x, y + height);
}

/** Returns the points with these coordinates, which are x and y in turn. */
function corners(...coordinates: number[]): Point[] {
  return Array.from({ length: coordinates.length / 2 }, (_, index) => [
    coordinates[2 * index] ?? 0,
    coordinates[2 * index + 1] ?? 0,
  ]);
}
