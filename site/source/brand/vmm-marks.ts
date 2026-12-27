//! The marks of the VMMs, for a place directly before the name. The README of the site has the source
//! of each one.

import type { Vmm } from "../benchmarks/results.ts";
import { html, type Markup } from "../html.ts";
import { drawMark } from "./logo.ts";

/** Returns the mark of a VMM. The page must be at the root of the site. */
export function drawVmmMark(vmm: Vmm): Markup {
  if (vmm === "kiln") return drawMark();
  return html`<img src="assets/logos/${vmm}.svg" alt="">`;
}
