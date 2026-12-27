//! A live fork: one band, the running parent, splits into one band for each clone.
//!
//! The band of the parent is as wide as those of all clones together, because each clone has all
//! that the parent has. The text on the bands is that of a terminal: the parent has done the common
//! part, and each clone continues with a command of its own. The commands are an example.
//!
//! The names and commands are text of the page, so they have the same size at every width. Only the
//! split is a drawing. On a wide screen, the bands go to the right, and the drawing is stretched. On
//! a phone, they come from above, and turn to the right one after the other.

import { html, type Markup } from "../html.ts";

/** The height of the band of a clone, and the distance between two of them, on a wide screen. */
export const WIDE = { band: 32, pitch: 48 };

/** The same measures on a phone, the end of the bands, and the inner radius of their turns. */
export const NARROW = { band: 14, pitch: 42, end: 168, radius: 7 };

/** What the parent has done before the fork. */
const HISTORY = ["$ git clone app", "$ npm ci", "$ npm test", "2 failed"];

/** What each clone does after the fork. */
const ATTEMPTS = [
  "$ vi auth.ts",
  "$ git revert @",
  "$ npm i zod@3",
  "$ vi cart.ts",
  "$ git bisect",
  "$ rm -r .cache",
  "$ npm run lint",
  "$ vi routes.ts",
  "$ npm audit",
  "$ git log -p",
];

/** A fork: the texts above both sides, and the times of the first and the last clone in ms. */
export interface Fork {
  before: string;
  after: string;
  first: number;
  last: number;
}

/** The factor by which the animation is slower than the fork. */
const SLOWDOWN = 60;

/**
 * Returns the time at which each clone runs. Only the first and the last one are measured, and the
 * others are evenly spaced.
 */
export function startTimes({ first, last }: Fork, clones: number): number[] {
  return Array.from(
    { length: clones },
    (_, index) => first + ((last - first) * index) / (clones - 1),
  );
}

/** Draws the fork of a VM. The clones have the names that `kiln fork` gives them. */
export function drawForkBands(vm: string, clones: number, fork: Fork): Markup {
  if (clones !== ATTEMPTS.length) throw new Error(`There are ${ATTEMPTS.length} commands`);
  const style = `--clones:${clones};--band:${WIDE.band}px;--pitch:${WIDE.pitch}px;--narrow-band:${NARROW.band}px;--narrow-pitch:${NARROW.pitch}px;--narrow-end:${NARROW.end}px;--first:${fork.first}ms;--last:${fork.last}ms;--slowdown:${SLOWDOWN}`;
  const times = startTimes(fork, clones);
  return html`<div class="fork-bands" style="${style}">
<p class="before">${fork.before}</p>
<div class="history"><b>${vm}</b>${HISTORY.map((line) => html`<code>${line}</code>`)}</div>
<p class="after">${fork.after}</p>
${drawFan(clones)}${drawTurns(clones)}
<ol>${ATTEMPTS.map((line, index) => html`<li style="--time:${(times[index] ?? 0).toFixed(1)}ms"><b>${vm}-${index + 1}</b><code>${line}</code></li>`)}</ol>
</div>`;
}

/** Returns the upper edge of each band, on the left and on the right of the split. */
export function edges(clones: number): { from: number; to: number }[] {
  const { band, pitch } = WIDE;
  const above = ((clones - 1) * (pitch - band)) / 2;
  return Array.from({ length: clones }, (_, index) => ({
    from: above + index * band,
    to: index * pitch,
  }));
}

function drawFan(clones: number): Markup {
  const { band, pitch } = WIDE;
  const paths = edges(clones).map(({ from, to }, index) => {
    // Neighbours overlap a little on the left, so that no line is visible between them.
    const lower = from + band + (index < clones - 1 ? 0.5 : 0);
    return html`<path d="M0 ${from}C50 ${from} 50 ${to} 100 ${to}V${to + band}C50 ${to + band} 50 ${lower} 0 ${lower}Z"/>`;
  });
  return html`<svg class="wide" viewBox="0 0 100 ${(clones - 1) * pitch + band}" preserveAspectRatio="none" aria-hidden="true">${paths}</svg>`;
}

/** The right band turns first, so that no band crosses another one. */
function drawTurns(clones: number): Markup {
  const { band, pitch, end, radius } = NARROW;
  const outer = band + radius;
  const paths = Array.from({ length: clones }, (_, index) => {
    const left = (clones - 1 - index) * band;
    const top = index * pitch + radius;
    const right = left + band;
    return html`<path d="M${left} 0V${top + band - outer}a${outer} ${outer} 0 0 0 ${outer} ${outer}H${end}V${top}H${right + radius}a${radius} ${radius} 0 0 1 -${radius} -${radius}V0Z"/>`;
  });
  // Neighbours touch until the right one turns. A line over the edge hides the gap that some
  // renderers leave there.
  const seams = Array.from(
    { length: clones - 1 },
    (_, index) => `M${(clones - 1 - index) * band} 0V${index * pitch}`,
  );
  const height = (clones - 1) * pitch + band + radius;
  return html`<svg class="narrow" viewBox="0 0 ${end} ${height}" width="${end}" height="${height}" aria-hidden="true">${paths}<path class="seams" d="${seams.join("")}"/></svg>`;
}
