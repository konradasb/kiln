//! The live copy of a snapshot: the first pass copies all pages while the guest runs, and each of the
//! next ones copies only the pages that the guest wrote during the pass before it. The guest is
//! paused for the last pass.
//!
//! The number of pages is an example. The drawing is consistent, though: a write of the guest during
//! a pass is a page of the next pass, and time goes to the right at one page per step.

import { html, type Markup } from "../html.ts";

/** The pages of the first pass, and the steps of each pass at which the guest writes to a page. */
export interface Copy {
  pages: number;
  writes: readonly (readonly number[])[];
}

/** A pass: its first step, and the number of its pages. */
export interface Pass {
  start: number;
  pages: number;
}

/** The measures of a drawing. */
interface Shape {
  name: "wide" | "narrow";
  copy: Copy;
  width: number;
  /** The width of a page. */
  step: number;
  /** The space for the names on the left. On a phone, the names are above the rows. */
  names: number;
  row: number;
}

const SHAPES: readonly Shape[] = [
  {
    name: "wide",
    copy: {
      pages: 60,
      writes: [
        [5, 13, 18, 27, 33, 41, 46, 55],
        [2, 6],
      ],
    },
    width: 1300,
    step: 14,
    names: 236,
    row: 82,
  },
  {
    name: "narrow",
    copy: { pages: 24, writes: [[4, 10, 15, 21], [1]] },
    width: 328,
    step: 9.4,
    names: 0,
    row: 92,
  },
];

/** The height of a page, and of the line of the guest. */
const [PAGE, LINE] = [26, 12];

/** Returns the passes of a copy. */
export function passes({ pages, writes }: Copy): Pass[] {
  const result: Pass[] = [{ start: 0, pages }];
  for (const during of writes) {
    const { start, pages: before } = result.at(-1) as Pass;
    result.push({ start: start + before, pages: during.length });
  }
  return result;
}

/** Draws a copy during which the guest is paused for a time. */
export function drawCopy(pause: string): Markup {
  return html`${SHAPES.map((shape) => drawShape(shape, pause))}`;
}

function drawShape({ name, copy, width, step, names, row }: Shape, pause: string): Markup {
  const all = passes(copy);
  const last = all.at(-1) as Pass;
  const x = (at: number) => Math.round((names + at * step) * 10) / 10;
  const isWide = name === "wide";
  const top = 34;
  const rowTop = (index: number) =>
    top + LINE + (index + 1) * row - (isWide ? PAGE : 0) + (isWide ? 0 : -8);
  const height = rowTop(all.length - 1) + PAGE + 4;

  const cells = all.map(({ start, pages }, index) => {
    const separators = Array.from(
      { length: pages - 1 },
      (_, page) => `M${x(start + page + 1)} ${rowTop(index)}v${PAGE}`,
    );
    return html`<g class="${index === 0 ? "pages" : "pages written"}"><rect x="${x(start)}" y="${rowTop(index)}" width="${Math.round(pages * step * 10) / 10}" height="${PAGE}"/><path d="${separators.join("")}"/></g>`;
  });
  const writes = copy.writes.map((during, index) => {
    const { start } = all[index] as Pass;
    const next = all[index + 1] as Pass;
    return during.map((at, position) => {
      const middle = x(start + at + 0.5);
      return html`<path class="write" d="M${middle} ${top + LINE}V${rowTop(index)}"/><path class="again" d="M${middle} ${rowTop(index) + PAGE}L${x(next.start + position + 0.5)} ${rowTop(index + 1)}"/><rect class="mark" x="${x(start + at)}" y="${rowTop(index)}" width="${step}" height="${PAGE}"/>`;
    });
  });
  const labels = isWide
    ? ["Pass 1: all pages", "Pass 2: written during pass 1", "Last pass: written during pass 2"]
    : ["Pass 1: all pages", "Pass 2: written in pass 1", "Last pass"];
  const [from, to] = [x(last.start), x(last.start + last.pages)];
  const label = (text: string, index: number) =>
    isWide
      ? html`<text x="0" y="${rowTop(index) + PAGE / 2 + 5}">${text}</text>`
      : html`<text x="0" y="${rowTop(index) - 10}">${text}</text>`;
  return html`<svg class="copy-passes ${name}" viewBox="0 0 ${width} ${height}" aria-hidden="true">
<path class="pause" d="M${from} ${top - 8}V${rowTop(all.length - 1)}M${to} ${top - 8}V${rowTop(all.length - 1)}"/>
${writes}${cells}
<path class="running" d="M${names} ${top + LINE / 2}H${from}M${to} ${top + LINE / 2}H${width}"/>
<text class="guest" x="0" y="${isWide ? top + LINE : top - 14}">Guest runs</text>
<text class="paused" x="${isWide ? (from + to) / 2 : width}" y="${top - 14}" text-anchor="${isWide ? "middle" : "end"}">paused ${pause}</text>
${labels.map(label)}
</svg>`;
}
