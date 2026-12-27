//! The lists of the decision records and of the releases.

import { relativeAddress } from "../addresses.ts";
import { DECISIONS_PATH, type DocumentPage, RELEASES_PATH } from "../documents/catalogue.ts";
import { html, type Markup } from "../html.ts";
import type { RenderedDocument } from "../markdown/render.ts";

/** A record with its rendered text. */
export interface RenderedRecord {
  page: DocumentPage;
  document: RenderedDocument;
}

/** Records that explain the main parts of the design, for a reader who does not know where to start. */
const FIRST_READS: readonly { label: string; reason: string }[] = [
  { label: "0058", reason: "why a clone is a forked process, with the alternatives in numbers" },
  { label: "0108", reason: "where the time of a fork goes, down to the KVM calls" },
  { label: "0052", reason: "how a guest runs before its memory has arrived" },
  { label: "0020", reason: "which system calls each thread may use" },
  { label: "0096", reason: "what tenants must not share, even without a secret in it" },
  { label: "0006", reason: "how the benchmarks compare the VMMs, and what they leave out" },
];

/** Lists the decision records. */
export function renderDecisionList(records: readonly RenderedRecord[]): RenderedDocument {
  const titleOf = (label: string): string => {
    const record = records.find(({ page }) => page.label === label);
    if (record === undefined) throw new Error(`Decision ${label} is not published`);
    return withoutNumber(record.document.title);
  };
  const link = (label: string, content: Markup) =>
    html`<a href="${relativeAddress(DECISIONS_PATH, `${DECISIONS_PATH}${label}/`)}">${content}</a>`;
  return {
    title: "Decision records",
    description:
      "The reasons for the design of Kiln: the context, the choice, the measurements and the rejected alternatives.",
    contents: [],
    html: html`<p>Each record describes one decision: its context, the choice, the measurements behind it, and the rejected alternatives. A record is not rewritten when a later one changes it, so older records can describe a state that has changed. They then name the later record.</p>
<h2 id="starting-points">Starting points</h2>
<ul data-pagefind-ignore>${FIRST_READS.map(({ label, reason }) => html`<li>${link(label, html`${titleOf(label)}`)}: ${reason}</li>`)}</ul>
<h2 id="all-records">All records</h2>
<label class="record-filter" hidden>Filter by title or number<input type="text" autocomplete="off" spellcheck="false"></label>
<ol class="records" data-pagefind-ignore>${records.map(({ page }) => html`<li>${link(page.label, html`<span>${page.label}</span> ${titleOf(page.label)}`)}</li>`)}</ol>`
      .text,
  };
}

/** Lists the releases. */
export function renderReleaseList(releases: readonly RenderedRecord[]): RenderedDocument {
  return {
    title: "Release notes",
    description: "The changes in each release of Kiln, with the incompatible ones.",
    contents: [],
    html: html`${releases.map(({ page, document }) => html`<h2 id="${page.label}"><a href="${relativeAddress(RELEASES_PATH, page.path)}">Kiln ${page.label}</a></h2><p>${document.description}</p>`)}`
      .text,
  };
}

function withoutNumber(title: string): string {
  return title.replace(/^\d{4}: /, "");
}
