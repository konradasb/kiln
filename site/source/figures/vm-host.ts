//! A host as a wall of screens, one for each VM. The area of a screen is the memory of the VM. With
//! JavaScript, each screen shows the program of its guest.

import {
  HOST_VMS,
  type HostVm,
  memoryOf,
  PHONE_COLUMNS,
  WALL_COLUMNS,
  WALL_ROWS,
} from "../browser/host-vms.ts";
import { html, type Markup } from "../html.ts";

/** The last line of a Linux kernel whose first program has ended. */
const PANIC = "Kernel panic - not syncing: Attempted to kill init!";

/** Draws the wall. */
export function drawVmHost(): Markup {
  const label = `A wall of screens. Each one belongs to a VM, and shows the program of its guest. If one guest crashes, the others keep running.`;
  return html`<div class="host" role="img" aria-label="${label}" data-columns="${WALL_COLUMNS}" style="--columns:${WALL_COLUMNS};--rows:${WALL_ROWS};--phone-columns:${PHONE_COLUMNS}">${HOST_VMS.map(drawVm)}</div>`;
}

function drawVm(vm: HostVm, index: number): Markup {
  const [column, row, width, height] = vm.place;
  const place = `--column:${column};--row:${row};--width:${width};--height:${height}`;
  return html`<div class="vm${!vm.isOnPhone && " wide-only"}" data-vm="${index}" data-name="${vm.name}" style="${place}"><canvas></canvas><span class="label"><b>${vm.name}</b>${width > 1 && html` <span>${memoryOf(vm)}</span>`}</span><span class="panic">${PANIC}</span></div>`;
}
