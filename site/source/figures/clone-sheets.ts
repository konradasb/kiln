//! The memory of a family of forks, as an exploded drawing to scale. The block is the memory that the
//! parent uses, and all clones share it. The sheets above it are the memory that each clone adds.
//!
//! There are two drawings, because the names of the clones would be too small on a phone.

import { headline } from "../benchmarks/rounding.ts";
import { html, type Markup } from "../html.ts";
import { DOWNWARDS, Projection, round, SIDEWAYS } from "./projection.ts";

/** The memory of a parent and of each of its clones, in MiB. */
export interface FamilyMemory {
  parent: number;
  clone: number;
  clones: number;
}

/** The measures of a drawing, in the units of its coordinate system. */
interface Shape {
  name: "wide" | "narrow";
  /** The size of the block. */
  length: number;
  depth: number;
  /** The height of a MiB, for the block and for the sheets. */
  scale: number;
  /** The distance between two sheets. */
  gap: number;
  /** The space on the right for the names and the sum, and the part of it for the names. */
  labels: number;
  names: number;
}

const SHAPES: readonly Shape[] = [
  { name: "wide", length: 250, depth: 210, scale: 1.15, gap: 14, labels: 176, names: 80 },
  { name: "narrow", length: 136, depth: 116, scale: 0.7, gap: 9, labels: 104, names: 4 },
];

/** The space around the drawing. */
const MARGIN = 3;

/** Draws both sizes, with the sheets from the first clone upwards. */
export function drawCloneSheets(memory: FamilyMemory, vm: string): Markup {
  return html`${SHAPES.map((shape) => draw(shape, memory, vm))}`;
}

function draw(shape: Shape, { parent, clone, clones }: FamilyMemory, vm: string): Markup {
  const { name, length, depth, scale, gap } = shape;
  const [block, sheet] = [parent * scale, clone * scale];
  const pitch = sheet + gap;
  const top = block + clones * pitch;
  const projection = new Projection([MARGIN, MARGIN + top + DOWNWARDS * depth], 17);
  const width = Math.ceil(SIDEWAYS * (length + depth) + MARGIN + shape.labels);
  const height = Math.ceil(top + DOWNWARDS * (length + depth) + 2 * MARGIN);

  const levels = Array.from({ length: clones }, (_, index) => block + gap + index * pitch);
  const sheets = levels.map((z, index) => {
    const [x, y] = projection.project(length, depth, z + sheet / 2);
    const label =
      name === "wide" &&
      html`<path class="leader" d="M${round(x + 5)} ${round(y)}h16"/><text class="name" x="${round(x + 27)}" y="${round(y + 4)}">${vm}-${index + 1}</text>`;
    // While the sheets are closed, they lie on each other without a gap.
    return html`<g class="sheet" style="--closed:${round((index + 1) * gap)}px">${projection.box("solid", [0, 0, z, length, depth, sheet])}${label}</g>`;
  });

  const [right, last] = projection.project(length, depth, levels.at(-1) ?? 0);
  const [, first] = projection.project(length, depth, levels[0] ?? 0);
  const bracket = round(right + shape.names + 16);
  const middle = round((first + last) / 2);
  return html`<svg class="clone-sheets ${name}" viewBox="0 0 ${width} ${height}" aria-hidden="true">
<g class="part shared">${projection.box("solid", [0, 0, 0, length, depth, block])}${projection.writeOnFront(`${parent} MiB`, 14, block - 32)}${name === "wide" && html`${projection.writeOnFront(`used by ${vm},`, 14, block - 66)}${projection.writeOnFront("shared by all", 14, block - 88)}`}</g>
<g class="part own">${sheets}<path class="leader" d="M${round(bracket - 6)} ${round(last - 5)}h6V${round(first + 5)}h-6"/><text class="sum" x="${round(bracket + 9)}" y="${middle}">${headline(clone * clones)} MiB</text><text class="name" x="${round(bracket + 9)}" y="${round(middle + 18)}">${name === "wide" ? "in total" : `${clones} clones`}</text></g>
</svg>`;
}
