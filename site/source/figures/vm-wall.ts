//! Displays of VMs next to each other, one for each VMM. They show the moment at which the first
//! VMM has started all of its VMs. With JavaScript, they become an animation.

import { VMM_NAMES, type Vmm } from "../benchmarks/results.ts";
import { drawVmmMark } from "../brand/vmm-marks.ts";
import { COLUMNS, ROWS } from "../browser/dancer.ts";
import { danceAt, FLEET, openingFrame } from "../browser/vm-display.ts";
import { html, type Markup } from "../html.ts";

/** The start of the VMs with a VMM. */
export interface FleetStart {
  vmm: Vmm;
  /** VMs per second. */
  rate: number;
  /** The time until all VMs run, and the memory of one VM, for people. */
  time: string;
  memory: string;
}

/** Returns the number of VMs that run when the first VMM has started all of them. */
export function runningAtFirstFinish(starts: readonly FleetStart[], rate: number): number {
  return Math.round((FLEET * rate) / (starts[0]?.rate ?? rate));
}

/** Draws the wall. */
export function drawVmWall(starts: readonly FleetStart[]): Markup {
  const fleet = FLEET.toLocaleString("en");
  const firstTime = starts[0]?.time ?? "";
  const result = starts.map(({ vmm, time }) => `${VMM_NAMES[vmm]}: ${time}`).join(", ");
  const drawDisplay = ({ vmm, rate, time, memory }: FleetStart) => {
    const running = runningAtFirstFinish(starts, rate);
    const count = running.toLocaleString("en");
    const label = `A display of dots. One dot is one VM, and ${fleet} dots form a dancing figure. After ${firstTime}, ${count} of them are lit.`;
    return html`<figure class="${vmm}" data-rate="${rate}" data-frames="${frameRate(rate)} frames/s">
<div role="img" aria-label="${label}">${drawStill(vmm, running)}<canvas></canvas></div>
<figcaption><span class="name">${drawVmmMark(vmm)}${VMM_NAMES[vmm]}</span><b>${Math.round(rate).toLocaleString("en")} <small>VMs/s</small></b><span><span>${fleet} VMs in ${time},</span> <span>${memory} MiB each</span></span><output aria-live="off">${count} VMs after ${firstTime}</output></figcaption>
</figure>`;
  };
  return html`<div class="wall" style="--columns:${COLUMNS};--rows:${ROWS}" data-result="${result}">${starts.map(drawDisplay)}</div>`;
}

function drawStill(vmm: Vmm, vms: number): Markup {
  const dots = openingFrame(vms).flatMap((isLit, index) =>
    isLit ? [`M${(index % COLUMNS) + 0.5} ${Math.floor(index / COLUMNS) + 0.5}h0`] : [],
  );
  const id = `dark-${vmm}`;
  return html`<svg viewBox="0 0 ${COLUMNS} ${ROWS}" aria-hidden="true"><pattern id="${id}" width="1" height="1" patternUnits="userSpaceOnUse"><circle cx=".5" cy=".5" r=".4"/></pattern><rect x="-${COLUMNS}" width="${3 * COLUMNS}" height="${ROWS}" fill="url(#${id})"/><path d="${dots.join("")}"/></svg>`;
}

/** Returns the frames per second at a rate, with a decimal place only if it is needed. */
function frameRate(rate: number): string {
  const { framesPerSecond } = danceAt(rate);
  return framesPerSecond.toFixed(framesPerSecond < 10 ? 1 : 0);
}
