//! The commands of the quick start, and the same fork from a program. The code comes from the
//! README and from the SDK guide, whose tests run it.

import { QUICK_START_PATH } from "../../documents/catalogue.ts";
import { html, Markup } from "../../html.ts";
import { codeBlocksOf } from "../../markdown/code-blocks.ts";
import { languageTabs } from "../../markdown/language-tabs.ts";
import { renderCode } from "../../markdown/render.ts";

/** The steps, each with a text that identifies its code block in the README. */
const STEPS = [
  {
    title: "Download",
    text: "One static binary, and a small guest to try it with.",
    contains: "curl -fsSL",
  },
  {
    title: "Start a VM",
    text: "It runs in the background. Its writes go to the overlay, so VMs can share the image.",
    contains: "kiln run --detach",
  },
  {
    title: "Fork the VM",
    text: "The note was written once, before the fork. Each of the three clones has it.",
    contains: "kiln fork",
  },
];

/** The names of the languages of the SDK guide. */
const LANGUAGES: Record<string, string> = { python: "Python", go: "Go", ts: "TypeScript" };

/** Renders the section. */
export function renderFirstSteps(): Markup {
  const blocks = codeBlocksOf("README.md", "Quick start");
  const steps = STEPS.map(({ title, text, contains }) => {
    const block = blocks.find(({ code }) => code.includes(contains));
    if (block === undefined) throw new Error(`The quick start has no command "${contains}"`);
    return html`<li><div><h3>${title}</h3><p>${text}</p></div>${new Markup(renderCode(block.code, block.language))}</li>`;
  });
  const examples = codeBlocksOf("docs/sdk/README.md", "Clone a running VM").map(
    ({ language, code }) => ({
      language: LANGUAGES[language] ?? language,
      code: renderCode(code, language),
    }),
  );
  return html`<section class="first-steps" aria-labelledby="first-steps">
<div class="heading">
<h2 id="first-steps">Fork a VM on your own host</h2>
<p class="lead">You need Linux on an x86-64 processor, and <code>/dev/kvm</code>. Nothing here needs root. <a href="${QUICK_START_PATH}">Complete quick start</a></p>
</div>
<ol class="steps">${steps}<li><div><h3>The same from a program</h3><p>The SDKs for Python, Go and TypeScript have no dependencies. There is one for Rust, too. <a href="docs/sdk/">SDK guide</a>, <a href="docs/api/">HTTP API</a></p></div>${new Markup(languageTabs("sdk", examples))}</li></ol>
</section>`;
}
