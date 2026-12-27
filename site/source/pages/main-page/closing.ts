//! The end of the main page: all pages of the documentation, the links of the footer, and the
//! wordmark that grows out of a field of dots behind them.

import type { HostResults } from "../../benchmarks/results.ts";
import { drawGithubMark } from "../../brand/github-mark.ts";
import { BLOG_PATH, type DocumentPage, INDEX, NAVIGATION } from "../../documents/catalogue.ts";
import { drawVmWordmark } from "../../figures/vm-wordmark.ts";
import { html, type Markup } from "../../html.ts";
import { REPOSITORY_URL } from "../../repository.ts";

/** A group with more pages than this has two columns. */
const LONG_GROUP = 11;

/** Renders the footer of the main page. */
export function renderClosing(results: HostResults): Markup {
  const link = ({ path, label }: DocumentPage) => html`<li><a href="${path}">${label}</a></li>`;
  const groups = NAVIGATION.map(({ title, pages }) => {
    const links = pages.filter((page) => page !== INDEX).map(link);
    return html`<div${links.length > LONG_GROUP && html` class="long"`}><h3>${title}</h3><ul>${links}</ul></div>`;
  });
  return html`<footer class="closing">
<div class="heading"><h2 id="documentation">Documentation</h2>
<nav aria-label="Project"><a class="github" href="${REPOSITORY_URL}">${drawGithubMark()}GitHub</a><a href="${BLOG_PATH}">Blog</a><a href="${REPOSITORY_URL}/releases">Releases</a><a href="${REPOSITORY_URL}/blob/main/SECURITY.md">Report a vulnerability</a><a href="${REPOSITORY_URL}/blob/main/LICENSE">Apache License 2.0</a></nav></div>
<nav class="directory" aria-labelledby="documentation">${groups}</nav>
${drawVmWordmark(results)}
</footer>`;
}
