//! Highlighting of PromQL, which the highlighter does not support.

import { escapeHtml } from "../html.ts";

/** Strings, functions, keywords and durations, in this order. */
const TOKENS =
  /(?<string>"[^"]*")|(?<title>\b[a-z_]+(?=\())|(?<keyword>\b(?:by|without|on|ignoring|and|or|unless)\b)|(?<number>\b\d+(?:\.\d+)?(?:ms|[smhdwy])?\b)/g;

/** Returns a query as HTML with the class names of the highlighter. */
export function highlightPromql(query: string): string {
  let html = "";
  let end = 0;
  for (const match of query.matchAll(TOKENS)) {
    const kind = Object.entries(match.groups ?? {}).find(([, text]) => text !== undefined)?.[0];
    html += escapeHtml(query.slice(end, match.index));
    html += `<span class="hljs-${kind}">${escapeHtml(match[0])}</span>`;
    end = match.index + match[0].length;
  }
  return html + escapeHtml(query.slice(end));
}
