//! The first screen: what Kiln is, and a host with VMs that do not affect each other.

import { COLD_BOOT, FORK_ONE, RESTORE } from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS } from "../../benchmarks/results.ts";
import { duration } from "../../benchmarks/rounding.ts";
import { drawGithubMark } from "../../brand/github-mark.ts";
import { FLEET } from "../../browser/vm-display.ts";
import { QUICK_START_PATH } from "../../documents/catalogue.ts";
import { drawVmHost } from "../../figures/vm-host.ts";
import { html, type Markup } from "../../html.ts";
import { LATEST_RELEASE, REPOSITORY_URL } from "../../repository.ts";
import { GUEST } from "./guest.ts";

/** The number of clones of the measurement. The texts of the page call it "ten". */
export const CLONES = 10;

/** The name of the parent, as in the example at the start of the README. */
export const PARENT = "agent";

/** Renders the first screen. */
export function renderHero(results: HostResults, versionOfKiln: string): Markup {
  const time = (metric: string) => duration(results.median(metric));
  const fleet = FLEET.toLocaleString("en");
  return html`<section class="hero" aria-labelledby="title">
<div class="introduction">
<div>
<h1 id="title">MicroVMs in milliseconds</h1>
<dl class="times"><div><dt>Boot</dt><dd>${time(COLD_BOOT)}</dd></div><div><dt>Restore</dt><dd>${time(RESTORE)}</dd></div><div><dt>Fork</dt><dd>${time(FORK_ONE)}</dd></div></dl>
</div>
<div>
<p class="lead">Kiln is an open-source virtual machine monitor for Linux and KVM, written in Rust. It runs untrusted code in microVMs: sandboxes for AI agents, CI jobs and serverless functions.</p>
<p class="actions"><a class="action" href="${QUICK_START_PATH}">Quick start</a><a class="github" href="${REPOSITORY_URL}">${drawGithubMark()}Source on GitHub</a></p>
<p class="release"><a href="#open-source">Apache 2.0</a>, <a href="docs/versions-and-support/">release ${LATEST_RELEASE}</a></p>
</div>
</div>
<figure>
<div class="host-heading">
<p class="host-state">Every VM has a kernel of its own</p>
<div class="controls" hidden><button type="button" class="pause">Pause</button><button type="button" class="start">Crash a guest</button></div>
</div>
${drawVmHost()}
<p class="hidden" role="status"></p>
<figcaption>
<p><span class="hint" hidden>Click a VM to crash its guest.</span> The kernel of the guest panics, and the other VMs do not notice. Then the guest continues from a <a href="docs/snapshots/">snapshot</a>, which Kiln restores in ${time(RESTORE)}.</p>
<p class="conditions">The programs are an example, and the area of a VM is its memory. A host has space for many more: see <a href="#thousand">${fleet} VMs</a>. The times are medians of ${RUNS} runs with a ${GUEST.mebibytes} MiB guest: a boot ends when Linux starts its init process, a restore when the guest runs, and a <a href="docs/forks/">fork</a> when its first clone runs. AWS ${results.host.instance}, ${versionOfKiln}.</p>
</figcaption>
</figure>
</section>`;
}
