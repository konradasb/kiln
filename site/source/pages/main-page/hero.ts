//! The first screen: what Kiln is, and a fork.

import { FORK_ONE, FORK_TEN } from "../../benchmarks/metric-names.ts";
import { type HostResults, RUNS } from "../../benchmarks/results.ts";
import { duration } from "../../benchmarks/rounding.ts";
import { drawGithubMark } from "../../brand/github-mark.ts";
import { QUICK_START_PATH } from "../../documents/catalogue.ts";
import { drawForkBands } from "../../figures/fork-bands.ts";
import { html, type Markup } from "../../html.ts";
import { LATEST_RELEASE, REPOSITORY_URL } from "../../repository.ts";
import { GUEST } from "./guest.ts";

/** The number of clones of the measurement. The texts of the page call it "ten". */
export const CLONES = 10;

/** The name of the parent, as in the example at the start of the README. */
export const PARENT = "agent";

/** Renders the first screen. */
export function renderHero(results: HostResults, versionOfKiln: string): Markup {
  const [first, last] = [results.median(FORK_ONE), results.median(FORK_TEN)];
  return html`<section class="hero" aria-labelledby="title">
<div class="introduction">
<h1 id="title">Fork a running VM <span>in ${duration(first)}</span></h1>
<div>
<p class="lead">Kiln is an open-source virtual machine monitor for Linux and KVM, written in Rust. It runs untrusted code in microVMs: sandboxes for AI agents, CI jobs and serverless functions.</p>
<p class="actions"><a class="action" href="${QUICK_START_PATH}">Quick start</a><a class="github" href="${REPOSITORY_URL}">${drawGithubMark()}Source on GitHub</a></p>
<p class="release"><a href="#open-source">Apache 2.0</a>, <a href="docs/versions-and-support/">release ${LATEST_RELEASE}</a></p>
</div>
</div>
<figure>
${drawForkBands(PARENT, CLONES, { before: "One running VM", after: `Ten running VMs, ${duration(last)} later`, first, last })}
<div class="controls" hidden><button type="button" class="start">Fork in real time</button><button type="button" class="slow">60× slower</button></div>
<p class="hidden" role="status"></p>
<figcaption>
<p>A clone has the memory, the disk contents and the programs of its parent, and continues on its own. The parent keeps running. <a href="docs/forks/">Forks</a></p>
<p class="conditions">The first clone runs after ${duration(first)}. Medians of ${RUNS} runs, from the start of the command. The animation spaces the others evenly. The commands in the guests are an example. ${GUEST.mebibytes} MiB guest, AWS ${results.host.instance}, ${versionOfKiln}.</p>
</figcaption>
</figure>
</section>`;
}
