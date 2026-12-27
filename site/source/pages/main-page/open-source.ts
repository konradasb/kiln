//! What the repository contains, under which licence, and how to build and change it.

import { DECISIONS } from "../../documents/catalogue.ts";
import { html, Markup } from "../../html.ts";
import { renderCode } from "../../markdown/render.ts";
import { githubUrl, kindOf, REPOSITORY_URL } from "../../repository.ts";

/** The parts of the repository, by their paths. */
const PARTS: readonly { path: string; text: Markup }[] = [
  { path: "crates", text: html`The VMM, its devices, the jail, the command line and the Rust SDK` },
  { path: "sdk", text: html`The SDKs for Go, Python and TypeScript` },
  {
    path: "crates/kiln-bench",
    text: html`The harness that measures Kiln, Firecracker and Cloud Hypervisor`,
  },
  { path: "docs/benchmarks", text: html`The samples of every published measurement, as JSON` },
  {
    path: "docs/decisions",
    text: html`<a href="docs/decisions/">${DECISIONS.length} design decisions</a>, with the measurements and the rejected alternatives`,
  },
  {
    path: "docs/threat-model.md",
    text: html`The <a href="docs/threat-model/">threat model</a>, with the risks that remain`,
  },
  { path: "fuzz", text: html`Fuzz targets for the devices, the API and the snapshot files` },
];

/** The commands from a new clone to a tested change. */
export const COMMANDS = `git clone ${REPOSITORY_URL}
cd kiln
cargo xtask doctor  # lists missing tools
cargo xtask build   # builds a static binary
cargo xtask check   # runs the checks of CI`;

/** Renders the section. */
export function renderOpenSource(): Markup {
  return html`<section class="open-source" aria-labelledby="open-source">
<div class="heading">
<h2 id="open-source">Open source, Apache 2.0</h2>
<p class="lead">Everything that this page describes is in one repository: the code, the measurements and the reasons for the design. <a href="${REPOSITORY_URL}">Source code</a></p>
</div>
<div class="repository-parts">
<dl>${PARTS.map(({ path, text }) => html`<div><dt><a href="${addressOf(path)}">${path}</a></dt><dd>${text}</dd></div>`)}</dl>
<div>
${new Markup(renderCode(COMMANDS, "bash"))}
<p>Bug reports, fixes, documentation and measurements are welcome. Linux and macOS work as development environments, and there is no contributor licence agreement. <a href="${addressOf("CONTRIBUTING.md")}">Contributing</a>, <a href="${addressOf("SECURITY.md")}">security policy</a></p>
<p>The <a href="${addressOf("LICENSE")}">licence</a> covers all parts of Kiln. Two configurations of the guest kernel for tests are under GPL-2.0, and are not in the binaries. <a href="${addressOf("NOTICE")}">Notice</a></p>
</div>
</div>
</section>`;
}

function addressOf(path: string): string {
  const kind = kindOf(path);
  if (kind === undefined) throw new Error(`The repository has no ${path}`);
  return githubUrl(path, kind);
}
