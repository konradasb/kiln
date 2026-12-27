//! What a clone costs, and what it shares with its parent.

import { FORK_MEMORY } from "../../benchmarks/metric-names.ts";
import type { HostResults } from "../../benchmarks/results.ts";
import { headline } from "../../benchmarks/rounding.ts";
import { drawCloneSheets } from "../../figures/clone-sheets.ts";
import { html, type Markup } from "../../html.ts";
import { checkGuest, GUEST } from "./guest.ts";
import { CLONES, PARENT } from "./hero.ts";

/** Renders the section. */
export function renderCloneMemory(results: HostResults): Markup {
  checkGuest();
  const clone = results.median(FORK_MEMORY);
  const parent = GUEST.usedMebibytes;
  return html`<section class="clone-memory" aria-labelledby="clone-memory">
<div class="heading">
<h2 id="clone-memory">Ten clones add ${headline(clone * CLONES)} MiB</h2>
<p class="lead">Kiln clones the process of the VM with <code>fork(2)</code>. The kernel shares all pages between the parent and its clones, and copies one only when a VM writes to it.</p>
</div>
<div class="scene">
<div role="img" aria-label="A drawing to scale. A block is the ${parent} MiB that ${PARENT} uses. Above it, ${CLONES} thin sheets are the memory that the clones add, together ${headline(clone * CLONES)} MiB.">${drawCloneSheets({ parent, clone, clones: CLONES }, PARENT)}</div>
<div>
<div class="key">
<p class="shared"><b>${parent} MiB</b> used by the parent. All clones read the same pages. <a href="docs/forks/">Forks</a></p>
<p class="own"><b>${headline(clone)} MiB</b> for each idle clone: the pages that it has written, its page tables and its kernel memory. The heights are to scale.</p>
</div>
<dl>
<div><dt>Own disk</dt><dd>Each clone writes to a new overlay. Older data is a layer that all of them read. <a href="docs/disks/">Disks</a></dd></div>
<div><dt>Own network</dt><dd>Kiln creates one for each clone. The guest keeps its addresses, and the host reaches it at another one. <a href="docs/networks/">Networks</a></dd></div>
<div><dt>Own identity</dt><dd>Each clone has a new vsock socket, and its kernel reseeds its random numbers. <a href="docs/forks/#shared-and-separate-state">Separate state</a></dd></div>
<div><dt>Same tenant</dt><dd>Clones share memory, a user and a jail. Never fork the VM of one tenant for another. <a href="docs/threat-model/#a-family-of-forks-is-one-tenant">Threat model</a></dd></div>
</dl>
</div>
</div>
</section>`;
}
