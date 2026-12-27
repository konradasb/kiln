//! Durations as bars. The length of a bar is the duration, on a linear scale from zero.

import { type HostResults, VMM_NAMES, VMMS } from "../benchmarks/results.ts";
import { duration } from "../benchmarks/rounding.ts";
import { html, type Markup } from "../html.ts";

/** Draws the median of each VMM that supports the operation. The longest bar has the full length. */
export function drawDurations(results: HostResults, metric: string): Markup {
  const measured = results.metric(metric).results;
  const longest = Math.max(...measured.map(({ estimate }) => estimate.median));
  const rows = VMMS.flatMap((vmm) => {
    const result = measured.find((candidate) => candidate.vmm === vmm);
    if (result === undefined) return [];
    const { median } = result.estimate;
    const share = (median / longest).toFixed(4);
    return [
      html`<li class="${vmm}" style="--share:${share}"><span>${VMM_NAMES[vmm]}</span><i></i><b>${duration(median)}</b></li>`,
    ];
  });
  return html`<ul class="durations">${rows}</ul>`;
}
