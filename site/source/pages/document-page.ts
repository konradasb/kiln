//! The frame of a documentation page: navigation, content, table of contents, and the neighbours.

import { relativeAddress } from "../addresses.ts";
import { drawGithubMark } from "../brand/github-mark.ts";
import {
  DECISIONS,
  type DocumentPage,
  NAVIGATION,
  PAGES,
  RELEASE_NOTES,
} from "../documents/catalogue.ts";
import { html, Markup } from "../html.ts";
import type { Heading } from "../markdown/headings.ts";
import type { RenderedDocument } from "../markdown/render.ts";
import { githubUrl, kindOf, LATEST_RELEASE } from "../repository.ts";
import type { Page } from "./layout.ts";

/** The number of entries from which a table of contents has a filter. */
const FILTER_THRESHOLD = 30;

/** Closes the navigation in a narrow window before the first paint, so that the text comes first. */
const NAVIGATION_SCRIPT =
  'if(matchMedia("(width < 900px)").matches)document.querySelector(".navigation details").open=false';

/** Puts a document into its frame. `titles` has the titles of the pages that have only a number in the navigation. */
export function renderDocumentPage(
  page: DocumentPage,
  document: RenderedDocument,
  titles: ReadonlyMap<DocumentPage, string>,
): Page {
  const { title, anchor, description, contents } = document;
  return {
    path: page.path,
    title,
    description,
    kind: "document",
    scripts: ["contents"],
    content: html`<div class="columns">
<nav class="navigation" aria-label="Documentation"><details open><summary>All pages</summary>${renderNavigation(page)}</details><script>${new Markup(NAVIGATION_SCRIPT)}</script></nav>
<main id="content">
<article data-pagefind-body>
<p class="version" data-pagefind-ignore>${groupOf(page)} · Version ${LATEST_RELEASE}</p>
<h1${anchor !== undefined && html` id="${anchor}"`} data-pagefind-meta="title">${title}</h1>
${new Markup(document.html)}
</article>
${renderNeighbours(page, titles)}
</main>
${contents.length > 1 ? renderContents(contents) : html`<div class="contents"></div>`}
</div>`,
  };
}

function groupOf(page: DocumentPage): string {
  if (DECISIONS.includes(page)) return "Decision records";
  if (RELEASE_NOTES.includes(page)) return "Release notes";
  return NAVIGATION.find(({ pages }) => pages.includes(page))?.title ?? "Documentation";
}

function renderNavigation(current: DocumentPage): Markup {
  const isCurrent = ({ path }: DocumentPage) =>
    path === current.path ||
    (/^docs\/(decisions|releases)\/$/.test(path) && current.path.startsWith(path));
  const groups = NAVIGATION.map(
    ({ title, pages }) => html`<h2>${title}</h2>
<ul>${pages.map((page) => html`<li><a href="${relativeAddress(current.path, page.path)}"${isCurrent(page) && new Markup(' aria-current="page"')}>${page.label}</a></li>`)}</ul>`,
  );
  return html`${groups}`;
}

function renderContents(contents: readonly Heading[]): Markup {
  const top = Math.min(...contents.map(({ depth }) => depth));
  const entries = contents.map(
    ({ depth, anchor, text, meaning }) =>
      html`<li class="${depth === top ? "top" : "nested"}"><a href="#${anchor}">${meaning === undefined ? text : html`<b>${text}</b> ${meaning}`}</a></li>`,
  );
  const filter =
    contents.length >= FILTER_THRESHOLD &&
    html`<label hidden>Filter<input type="text" autocomplete="off" spellcheck="false"></label>`;
  return html`<nav class="contents" aria-labelledby="contents-title"><h2 id="contents-title">On this page</h2>${filter}<ul>${entries}</ul></nav>`;
}

/** Links to the source, and to the pages before and after this one. */
function renderNeighbours(page: DocumentPage, titles: ReadonlyMap<DocumentPage, string>): Markup {
  const series = [PAGES, DECISIONS, RELEASE_NOTES].find((pages) => pages.includes(page));
  const position = series?.indexOf(page) ?? -1;
  const previous = series?.[position - 1];
  const next = series?.[position + 1];
  const link = (neighbour: DocumentPage, direction: string, className: string) =>
    html`<a class="${className}" href="${relativeAddress(page.path, neighbour.path)}"><span>${direction}</span>${titles.get(neighbour) ?? neighbour.label}</a>`;
  const kind = kindOf(page.source) ?? "file";
  return html`<nav class="neighbours" aria-label="Neighbouring pages">${previous && link(previous, "Previous", "previous")}${next && link(next, "Next", "next")}</nav>
<p class="source">Source of this page: <a class="github" href="${githubUrl(page.source, kind)}">${drawGithubMark()}${page.source}</a></p>`;
}
