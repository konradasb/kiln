//! What Kiln does besides forks, snapshots and migrations, one sentence for each capability.

import { html, type Markup } from "../../html.ts";

/** Renders the section. */
export function renderCapabilities(): Markup {
  return html`<section class="capabilities" aria-labelledby="capabilities">
<h2 id="capabilities">In the same binary</h2>
<dl>
<div><dt><a href="docs/networks/">Networks with egress rules</a></dt><dd>Kiln creates a network for each VM. An allowlist limits what the guest reaches, and can change while it runs.</dd></div>
<div><dt><a href="docs/guest-agent/">Commands without a network</a></dt><dd><code>kiln exec</code> and <code>kiln cp</code> run commands and copy files through an agent in the guest, over vsock.</dd></div>
<div><dt><a href="docs/shared-directories/">Shared directories</a></dt><dd>A guest mounts a directory of the host over virtio-fs. A confined process for each directory opens the files.</dd></div>
<div><dt><a href="docs/memory-server-protocol/">Memory from your own server</a></dt><dd>Your program serves the memory of a restored guest on demand, for example from object storage, through a versioned protocol.</dd></div>
<div><dt><a href="docs/operations/">No daemon</a></dt><dd>Each VM is one process. <code>kiln ps</code>, <code>kiln logs</code> and <code>kiln rm</code> read a directory of the user.</dd></div>
<div><dt><a href="docs/spec/">One spec</a></dt><dd>A TOML file, the flags of the command line and an API request describe a VM with the same fields.</dd></div>
<div><dt><a href="docs/errors/">Stable error codes</a></dt><dd>Every error has a code that never changes its meaning. <code>kiln explain</code> prints its cause and its fix.</dd></div>
<div><dt><a href="docs/metrics/">Prometheus metrics</a></dt><dd>Each VM reports its state, its CPU time, its disks and its networks.</dd></div>
</dl>
<p><a href="docs/features/">Every feature, compared with Firecracker and Cloud Hypervisor</a></p>
</section>`;
}
