//! The layers between a guest and the host, from docs/ARCHITECTURE.md and docs/threat-model.md.

import { FORK_MEMORY } from "../../benchmarks/metric-names.ts";
import type { HostResults } from "../../benchmarks/results.ts";
import { headline } from "../../benchmarks/rounding.ts";
import { drawLayerStack, LAYERS, type Layer } from "../../figures/layer-stack.ts";
import { html, type Markup } from "../../html.ts";
import { GUEST } from "./guest.ts";
import { PARENT } from "./hero.ts";

/** The number of clones in the drawing. The narrow drawing has fewer. */
const CLONES = 4;

interface Entry {
  name: string;
  text: Markup;
}

/** Renders the section. */
export function renderLayers(results: HostResults): Markup {
  const entries = entriesOf(headline(results.median(FORK_MEMORY)));
  return html`<section aria-labelledby="layers">
<div class="heading">
<h2 id="layers">One VM, one process</h2>
<p class="lead">One stripe is one VM, and the layers in one piece are shared. Here, <code>${PARENT}</code> has been forked. The <a href="docs/threat-model/">threat model</a> states what the layers defend, and what remains your task.</p>
</div>
<div class="layers">
<div role="img" aria-label="An exploded drawing of a VM and its clones. From top to bottom: a guest and a process for each VM, inside one jail; the memory that they share, with a few pages of each VM; the host kernel with KVM; the processor.">${drawLayerStack(PARENT, CLONES)}</div>
<ol>${LAYERS.map((layer) => html`<li class="${layer}"><h3>${entries[layer].name}</h3><p>${entries[layer].text}</p></li>`)}</ol>
</div>
</section>`;
}

function entriesOf(cloneMemory: string): Record<Layer, Entry> {
  return {
    guest: {
      name: "Guest",
      text: html`Untrusted code with its own kernel. It sees virtio devices, a serial port, a clock and a power button. <a href="docs/threat-model/#attack-surface">Attack surface</a>`,
    },
    process: {
      name: "Kiln process",
      text: html`One for each VM, and no daemon. A control thread serves the API, a thread runs each vCPU, and workers serve the device queues. <a href="docs/architecture/#process-model">Process model</a>`,
    },
    filters: {
      name: "Thread filters",
      text: html`<a href="docs/decisions/0020/">Seccomp</a> and <a href="docs/decisions/0037/">Landlock</a> confine every thread. One that a guest can reach cannot open a file or start a program. No switch disables them.`,
    },
    jail: {
      name: "Jail",
      text: html`A user without capabilities, a root directory with only the files of the VM, and by default an empty network. It is optional, and clones stay in that of their parent. <a href="docs/jail/">Jail</a>`,
    },
    memory: {
      name: "Shared memory",
      text: html`The kernel copies a page only when a VM writes to it. Each orange page belongs to one VM. An idle clone adds ${cloneMemory} MiB, while its parent uses ${GUEST.usedMebibytes} MiB. <a href="docs/forks/">Forks</a>`,
    },
    kernel: {
      name: "Host kernel",
      text: html`KVM runs the guest. A guest that escapes KVM is in this kernel, and no layer above stops it. <a href="docs/threat-model/#residual-risks">Residual risks</a>`,
    },
    processor: {
      name: "Processor",
      text: html`x86-64 with VT-x or AMD-V, and aarch64. <a href="docs/operations/">Requirements</a>`,
    },
  };
}
