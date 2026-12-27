//! The start of 1,000 VMs from one snapshot. Only the first host has been measured.

import { FLEET_MEMORY, FLEET_RATE } from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS, VMMS, type Vmm } from "../../benchmarks/results.ts";
import { measurement } from "../../benchmarks/rounding.ts";
import { FLEET } from "../../browser/vm-display.ts";
import { drawVmWall } from "../../figures/vm-wall.ts";
import { html, type Markup } from "../../html.ts";

/** Renders the section. */
export function renderThousand(results: HostResults): Markup {
  const median = (metric: string, vmm: Vmm): number => {
    const result = results.metric(metric).results.find((candidate) => candidate.vmm === vmm);
    if (result === undefined) throw new Error(`${vmm} has no result for ${metric}`);
    return result.estimate.median;
  };
  const seconds = (vmm: Vmm) => `${(FLEET / median(FLEET_RATE, vmm)).toFixed(2)} s`;
  const starts = VMMS.map((vmm) => ({
    vmm,
    rate: median(FLEET_RATE, vmm),
    time: seconds(vmm),
    memory: measurement(median(FLEET_MEMORY, vmm)),
  }));
  const fleet = FLEET.toLocaleString("en");
  return html`<section class="thousand" aria-labelledby="thousand">
<div class="heading">
<h2 id="thousand">${fleet} VMs in ${seconds("kiln")}</h2>
<div class="controls" hidden><button type="button" class="pause">Pause</button><button type="button" class="start">Start ${fleet} VMs</button><button type="button" class="slow">10× slower</button></div>
<p class="lead">All are restored from one snapshot. Each guest loads its memory while it runs. <a href="docs/snapshots/#restore">How a restore works</a></p>
</div>
${drawVmWall(starts)}
<p class="hidden" role="status"></p>
<p class="conditions">Medians of ${RUNS} runs on an AWS ${results.host.instance}, 100 VMs at a time. Simulation at these rates, one dot for each VM. <a href="docs/benchmarks/${results.host.key}/#1000-vms-from-one-snapshot">Results</a></p>
</section>`;
}
