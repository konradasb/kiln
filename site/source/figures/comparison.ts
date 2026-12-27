//! The three VMMs side by side, as one group of bars for each operation. The bars of a group have a
//! linear scale of their own, which ends with the slowest VMM.

import {
  type HostResults,
  type Metric,
  type Standing,
  standingOf,
  VMM_NAMES,
  VMMS,
  type Vmm,
} from "../benchmarks/results.ts";
import { factor, quantity } from "../benchmarks/rounding.ts";
import { html, type Markup } from "../html.ts";

/** An operation in the comparison. Less is better for all of them. */
export interface Operation {
  title: string;
  /** What the value covers, or under which conditions it was measured. */
  detail: string;
  /** The name in the benchmark files. */
  metric: string;
  /** What the better VMM is, such as "faster". */
  advantage: "faster" | "shorter" | "smaller";
}

/** The opposites of the advantages. */
const DISADVANTAGES = { faster: "slower", shorter: "longer", smaller: "larger" } as const;

/** Draws the operations of a host. Those in which Kiln is not ahead have a group of their own. */
export function drawComparison(results: HostResults, operations: readonly Operation[]): Markup {
  const rows = operations.map((operation) => {
    const metric = results.metric(operation.metric);
    if (metric.better !== "lower") throw new Error(`"${metric.metric}" needs a scale of its own`);
    return { operation, metric, standing: standingOf(metric) };
  });
  const isLead = ({ standing }: { standing: Standing }) =>
    standing.kind === "ahead" || standing.kind === "alone";
  const others = rows.filter((row) => !isLead(row));
  return html`<ul class="comparison">${rows.filter(isLead).map(drawRow)}</ul>
${others.length > 0 && html`<h3 class="not-ahead">Kiln is level or behind</h3><ul class="comparison">${others.map(drawRow)}</ul>`}`;
}

function drawRow(row: { operation: Operation; metric: Metric; standing: Standing }): Markup {
  const { operation, metric, standing } = row;
  const longest = Math.max(...metric.results.map(({ estimate }) => estimate.median));
  return html`<li data-kind="${metric.unit === "ms" ? "duration" : "size"}">
<div class="operation"><strong>${operation.title}</strong><span>${operation.detail}</span></div>
<ul class="bars">${VMMS.map((vmm) => drawBar(metric, vmm, longest))}</ul>
<p class="claim ${standing.kind}">${claim(standing, operation)}</p>
</li>`;
}

function drawBar(metric: Metric, vmm: Vmm, longest: number): Markup {
  const result = metric.results.find((candidate) => candidate.vmm === vmm);
  if (result === undefined) {
    return html`<li class="${vmm}"><span>${VMM_NAMES[vmm]}: not supported</span></li>`;
  }
  const { median } = result.estimate;
  const share = (median / longest).toFixed(4);
  return html`<li class="${vmm}" style="--share:${share}"><i></i><span>${VMM_NAMES[vmm]} <b>${quantity(median, metric.unit)}</b></span></li>`;
}

function claim(standing: Standing, { advantage }: Operation): Markup {
  switch (standing.kind) {
    case "alone":
      return html`Only in Kiln`;
    case "ahead":
      return html`<b>${factor(standing.factor)}×</b> ${advantage} than ${VMM_NAMES[standing.rival]}`;
    case "level":
      return html`Level with ${VMM_NAMES[standing.rival]}`;
    case "behind":
      return html`<b>${factor(standing.factor)}×</b> ${DISADVANTAGES[advantage]} than ${VMM_NAMES[standing.rival]}`;
  }
}
