//! The comparison with the other VMMs, on every host.

import {
  API_PAUSE,
  CLONES,
  COLD_BOOT,
  CREATE,
  INCREMENTAL_SNAPSHOT,
  MIGRATION,
  NETWORK_ROUND_TRIP,
  OVERHEAD,
  RESTORE,
  RESTORE_ANSWER,
  SNAPSHOT,
  SNAPSHOT_PAUSE,
  STARTUP,
} from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS } from "../../benchmarks/results.ts";
import { drawComparison, type Operation } from "../../figures/comparison.ts";
import { html, type Markup } from "../../html.ts";

/** The operations. The comparison itself separates those in which Kiln is not ahead. */
const OPERATIONS: readonly Operation[] = [
  {
    title: "VMM startup",
    detail: "until the first instruction of the guest",
    metric: STARTUP,
    advantage: "faster",
  },
  {
    title: "Cold boot",
    detail: "until the init process of Linux runs",
    metric: COLD_BOOT,
    advantage: "faster",
  },
  { title: "Restore", detail: "until the guest runs", metric: RESTORE, advantage: "faster" },
  {
    title: "Restore",
    detail: "until the guest answers on vsock",
    metric: RESTORE_ANSWER,
    advantage: "faster",
  },
  { title: "Snapshot", detail: "pause of the guest", metric: SNAPSHOT_PAUSE, advantage: "shorter" },
  {
    title: "Snapshot",
    detail: "4 GiB guest, until it is on disk",
    metric: SNAPSHOT,
    advantage: "faster",
  },
  {
    title: "Live migration",
    detail: "between two processes on one host",
    metric: MIGRATION,
    advantage: "faster",
  },
  {
    title: "Network",
    detail: "TCP request and response",
    metric: NETWORK_ROUND_TRIP,
    advantage: "faster",
  },
  { title: "Memory", detail: "of the VMM, for one VM", metric: OVERHEAD, advantage: "smaller" },
  {
    title: "Memory",
    detail: "of 50 guests of 1 GiB, restored from one snapshot",
    metric: CLONES,
    advantage: "smaller",
  },
  { title: "Create", detail: "the first API request", metric: CREATE, advantage: "faster" },
  { title: "Pause", detail: "API request", metric: API_PAUSE, advantage: "faster" },
  {
    title: "Incremental snapshot",
    detail: "until it is on disk",
    metric: INCREMENTAL_SNAPSHOT,
    advantage: "faster",
  },
];

/** Renders the section with a view for each host. */
export function renderMeasurements(hosts: readonly HostResults[]): Markup {
  return html`<section class="measurements" aria-labelledby="measurements">
<div class="heading">
<h2 id="measurements">Measured against Firecracker and Cloud Hypervisor</h2>
<p class="lead">Each VMM ran every operation ${RUNS} times, on the same host and with the same guest. A shorter bar is better. A difference counts only if the 95% intervals do not overlap.</p>
</div>
<fieldset class="hosts"><legend>Processor</legend>
${hosts.map(({ host }, index) => html`<input type="radio" name="host" id="host-${host.key}"${index === 0 && html` checked`}><label for="host-${host.key}">${host.name}</label>`)}
${hosts.map(renderHost)}
</fieldset>
<p><a href="docs/benchmarks/">All results, with the method</a>, also for disks and throughput. Kiln is not ahead in all of them.</p>
</section>`;
}

function renderHost(results: HostResults): Markup {
  const { host, versions } = results;
  return html`<div class="host-results ${host.key}">
${drawComparison(results, OPERATIONS)}
<p class="conditions">Medians of ${RUNS} runs on an AWS ${host.instance} server with ${host.processor}. The guest has 1 vCPU and 512 MiB, unless stated otherwise. ${versions}.</p>
</div>`;
}
