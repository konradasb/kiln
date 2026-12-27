//! The word of the logo, large and made of dots, at the end of the main page. One dot is one VM.

import { FLEET_ANSWER, FLEET_RATE } from "../benchmarks/metric-names.ts";
import type { HostResults } from "../benchmarks/results.ts";
import { LETTERS, type Point } from "../brand/logo.ts";
import { html, type Markup } from "../html.ts";

/** The distance between two dots, in the units of the logo. A stroke has four dots. */
const PITCH = 2;

/** The rows that are behind the text above the word. */
const BEHIND_TEXT = 8;

/** The rows below the text in which the dots reach their full size. */
const RISE = 5;

/** The rows at the lower end of the word that the edge of the page cuts off, with half of the next. */
const CUT_OFF = 3.5;

/** The position of a dot: its column and its row. */
type Dot = readonly [column: number, row: number];

/** Draws the word, with the time that Kiln needs to start as many VMs. */
export function drawVmWordmark(results: HostResults): Markup {
  const { dots: word, columns, rows: height } = wordmarkDots();
  const rows = height - CUT_OFF;
  const dots = word.filter(([, row]) => row < rows);
  const rate = results.median(FLEET_RATE);
  const paths = Array.from({ length: Math.ceil(rows) }, (_, row) => {
    const { size, opacity } = lookOfRow(row);
    const path = dots
      .filter((dot) => dot[1] === row)
      .map(([column]) => `M${column + 0.5} ${row + 0.5}h0`);
    return html`<path d="${path.join("")}" stroke-width="${size.toFixed(2)}" style="--strength:${Math.round(opacity * 100)}%"/>`;
  });
  const vms = dots.length.toLocaleString("en");
  return html`<div class="wordmark" data-rate="${rate}" data-answer="${results.median(FLEET_ANSWER)}" style="--columns:${columns};--rows:${rows};--behind:${BEHIND_TEXT}">
<p>One dot is one VM. At ${Math.round(rate).toLocaleString("en")} VMs/s, all ${vms} start in ${(dots.length / rate).toFixed(2)} s (calculated). <span class="speed" hidden></span></p>
<svg viewBox="0 0 ${columns} ${rows}" aria-hidden="true">${paths}</svg>
</div>`;
}

/** Returns the size and the opacity of the dots. Behind the text, they are small and pale. */
function lookOfRow(row: number): { size: number; opacity: number } {
  const share = Math.max(0, Math.min(1, (row - BEHIND_TEXT + 1) / RISE));
  return { size: 0.2 + 0.64 * share, opacity: 0.2 + 0.8 * share };
}

/** Returns the dots of the word, and the size of the grid. */
export function wordmarkDots(): { dots: Dot[]; columns: number; rows: number } {
  const corners = LETTERS.flat();
  const [left, top] = [
    Math.min(...corners.map(([x]) => x)),
    Math.min(...corners.map(([, y]) => y)),
  ];
  const columns = (Math.max(...corners.map(([x]) => x)) - left) / PITCH;
  const rows = (Math.max(...corners.map(([, y]) => y)) - top) / PITCH;
  const dots = Array.from(
    { length: columns * rows },
    (_, index): Dot => [index % columns, Math.floor(index / columns)],
  ).filter(([column, row]) => {
    // The centres of some dots are exactly on an edge of the k. Those on its left side are inside.
    const centre: Point = [left + (column + 0.5) * PITCH - 0.01, top + (row + 0.5) * PITCH];
    return LETTERS.some((letter) => contains(letter, centre));
  });
  return { dots, columns, rows };
}

/** Whether a point is in a polygon: a ray from it crosses the outline an odd number of times. */
function contains(polygon: readonly Point[], [x, y]: Point): boolean {
  return polygon.reduce((isInside, [x1, y1], index) => {
    const [x2, y2] = polygon[(index + 1) % polygon.length] ?? [x1, y1];
    const crosses = y1 > y !== y2 > y && x < x1 + ((y - y1) * (x2 - x1)) / (y2 - y1);
    return crosses ? !isInside : isInside;
  }, false);
}
