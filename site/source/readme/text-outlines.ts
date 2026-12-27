//! Replaces the texts of a drawing by their outlines. An image in the README cannot load a font.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { round } from "../figures/projection.ts";

/** The shape of a character, with the Y axis upwards. */
interface Glyph {
  advance: number;
  outline: string;
}

/** The characters of the drawings, in the font and the weight of the site. */
const FONT: { unitsPerEm: number; glyphs: Record<string, Glyph> } = JSON.parse(
  readFileSync(join(import.meta.dirname, "glyphs.json"), "utf8"),
);

/** The space between characters, as a part of the size. It is the same as in the style sheets. */
const LETTER_SPACING = -0.01;

/** Replaces each `<text>` by a group of paths. The size depends on the class of the text. */
export function outlineTexts(svg: string, sizeOf: (className: string) => number): string {
  return svg.replace(/<text([^>]*)>([^<]*)<\/text>/g, (_, attributes: string, label: string) => {
    const attribute = (name: string) => new RegExp(`${name}="([^"]*)"`).exec(attributes)?.[1] ?? "";
    const className = attribute("class");
    const scale = sizeOf(className) / FONT.unitsPerEm;
    const { paths, width } = arrange(label);
    const start = attribute("text-anchor") === "middle" ? -width / 2 : 0;
    const transform = `${attribute("transform")} scale(${scale.toFixed(4)} ${(-scale).toFixed(4)}) translate(${round(start)})`;
    return `<g class="text ${className}" transform="${transform}">${paths}</g>`;
  });
}

function arrange(label: string): { paths: string; width: number } {
  let width = 0;
  let paths = "";
  for (const character of label) {
    const glyph = FONT.glyphs[character];
    if (glyph === undefined) throw new Error(`glyphs.json has no "${character}"`);
    if (glyph.outline !== "") {
      paths += `<path transform="translate(${round(width)})" d="${glyph.outline}"/>`;
    }
    width += glyph.advance + LETTER_SPACING * FONT.unitsPerEm;
  }
  return { paths, width };
}
