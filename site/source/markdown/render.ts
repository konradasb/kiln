//! Markdown to HTML, for the subset that the documentation uses on GitHub.

import { slug } from "github-slugger";
import { Marked, type Token, type Tokens } from "marked";
import type { DocumentPage } from "../documents/catalogue.ts";
import { labelOfFile, resolveLink } from "../documents/links.ts";
import { escapeHtml, textOf } from "../html.ts";
import { renderDiagram } from "./diagram.ts";
import { findHeadings, type Heading, tableOfContents } from "./headings.ts";
import { highlight } from "./highlight.ts";
import { addLanguageTabs } from "./language-tabs.ts";
import { selectSections } from "./sections.ts";
import { joinTypes } from "./type-expressions.ts";

/** A rendered document. */
export interface RenderedDocument {
  title: string;
  /** The anchor of the title, if the document has one. */
  anchor?: string;
  /** The first paragraph as plain text, for search engines and previews. */
  description: string;
  /** The content, without the title. */
  html: string;
  contents: Heading[];
}

/** The length of a description, which search engines cut off after about 160 characters. */
const DESCRIPTION_LENGTH = 160;

/** The first column of the tables whose rows have anchors, because other pages refer to them. */
const ANCHORED_COLUMN = /^(?:Command|Metric|Name|Request)$/;

/** The width of the text, and the least widths of columns, in pixels, as in `document.css`. */
const TEXT_WIDTH = 780;
const FIRST_COLUMN_WIDTH = 130;
const COLUMN_WIDTH = 88;
const WIDE_COLUMN_WIDTH = 250;

/** The length of the longest number in a cell, such as `2,481 ms (2,470 to 2,490)`. */
const LONGEST_NUMBER = 34;

/** The number of characters from which a cell counts as a sentence. */
const SENTENCE_LENGTH = 60;

/** Renders a file of the repository as the content of a page. */
export function renderDocument(markdown: string, page: DocumentPage): RenderedDocument {
  const marked = new Marked({ gfm: true });
  let headings = new Map<Token, Heading>();
  let anchors = new Set<string>();
  let diagrams = 0;
  marked.use({
    renderer: {
      heading(token) {
        const heading = headings.get(token);
        const text = this.parser.parseInline(token.tokens);
        // A heading inside of a list or a quotation is not a part of the outline.
        if (heading === undefined) return `<p><strong>${text}</strong></p>\n`;
        return renderHeading(heading, text);
      },
      link(token) {
        return renderLink(token, this.parser.parseInline(token.tokens), page);
      },
      code({ text, lang = "" }) {
        if (lang === "mermaid") {
          diagrams += 1;
          return renderDiagram(text, `diagram-${diagrams}`);
        }
        return renderCode(text, lang);
      },
      table(token) {
        const table = renderTable(
          token,
          (cell) => this.parser.parseInline(cell.tokens),
          (code) => addRowAnchor(code, anchors),
        );
        return `<div class="table">${table}</div>\n`;
      },
    },
  });

  const renderInline = (inline: Token[]) => marked.Parser.parseInline(inline, marked.defaults);
  const allTokens = marked.lexer(markdown);
  const allHeadings = findHeadings(allTokens, renderInline);
  const tokens = selectSections(allTokens, allHeadings, page);
  const selected = new Set(tokens);
  headings = new Map([...allHeadings].filter(([token]) => selected.has(token)));

  const title = tokens.find((token) => headings.get(token)?.depth === 1);
  const heading = title && headings.get(title);
  anchors = new Set([...headings.values()].map(({ anchor }) => anchor));
  const body = tokens.filter((token) => token !== title);
  const paragraph = body.find(({ type }) => type === "paragraph") as Tokens.Paragraph | undefined;
  return {
    title: heading?.text ?? page.title ?? page.label,
    ...(heading !== undefined && { anchor: heading.anchor }),
    description: shorten(textOf(renderInline(paragraph?.tokens ?? []))),
    html: addLanguageTabs(cleanHtml(marked.parser(Object.assign(body, { links: {} })), anchors)),
    contents: tableOfContents(headings.values()),
  };
}

/** Returns a code block. Its frame is where the script adds the copy button. */
export function renderCode(code: string, language: string): string {
  return `<div class="code"><pre><code>${highlight(code, language)}</code></pre></div>\n`;
}

/** Returns a heading with a link to itself. */
export function renderHeading({ depth, anchor, text }: Heading, html: string): string {
  const label = escapeHtml(`Link to “${text}”`);
  const permalink = `<a class="permalink" data-pagefind-ignore href="#${anchor}" aria-label="${label}">#</a>`;
  return `<h${depth} id="${anchor}">${html} ${permalink}</h${depth}>\n`;
}

function renderLink({ href, title }: Tokens.Link, text: string, page: DocumentPage): string {
  const target = resolveLink(href, page);
  if (target.kind === "none") return text;
  const tooltip = title ? ` title="${escapeHtml(title)}"` : "";
  const label = labelOfFile(text, href, page) ?? text;
  return `<a href="${escapeHtml(target.address)}"${tooltip}>${label}</a>`;
}

function renderTable(
  { header, rows, align }: Tokens.Table,
  render: (cell: Tokens.TableCell) => string,
  addAnchor: (cell: string) => string,
): string {
  const isAnchored = ANCHORED_COLUMN.test(header[0]?.text ?? "");
  const wide = wideColumns({ header, rows });
  const row = (cells: Tokens.TableCell[], element: "th" | "td") => {
    const rendered = cells.map((cell, column) => {
      const isHeader = element === "th";
      const classes = [
        align[column],
        align[column] === "right" && !isHeader && cell.text.length > LONGEST_NUMBER && "sentence",
        isHeader && wide.has(column) && "wide",
        isHeader && cells.length === 2 && "unbroken",
      ].filter(Boolean);
      const attribute = classes.length > 0 ? ` class="${classes.join(" ")}"` : "";
      const isKey = isAnchored && element === "td" && column === 0;
      const content = isKey ? addAnchor(render(cell)) : render(cell);
      // A header without text describes nothing.
      const name = content === "" ? "td" : element;
      return `<${name}${attribute}>${content}</${name}>`;
    });
    // The search index takes the text without the tags, so the cells need a space between them.
    return `<tr>${rendered.join(" ")}</tr>`;
  };
  const body = rows.map((cells) => row(cells, "td")).join("\n");
  return `<table><thead>${row(header, "th")}</thead><tbody>${body}</tbody></table>`;
}

/**
 * Returns the columns with sentences that get more than the least width, as far as the text column
 * has space for them. The browser would otherwise make a column of sentences as narrow as the others.
 */
function wideColumns({ header, rows }: Pick<Tokens.Table, "header" | "rows">): Set<number> {
  const free = TEXT_WIDTH - FIRST_COLUMN_WIDTH - (header.length - 1) * COLUMN_WIDTH;
  const count = Math.max(0, Math.floor(free / (WIDE_COLUMN_WIDTH - COLUMN_WIDTH)));
  if (header.length < 3) return new Set();
  const longest = header.map((_, column) =>
    Math.max(0, ...rows.map((cells) => textOf(cells[column]?.text ?? "").length)),
  );
  return new Set(
    [...longest.keys()]
      .filter((column) => column > 0 && (longest[column] ?? 0) > SENTENCE_LENGTH)
      .sort((left, right) => (longest[right] ?? 0) - (longest[left] ?? 0))
      .slice(0, count),
  );
}

/** Makes each name in the first cell of a row a link to itself, unless its anchor is in use. */
function addRowAnchor(cell: string, anchors: Set<string>): string {
  if (!cell.startsWith("<code>")) return cell;
  return cell.replace(/<code>([^<]+)<\/code>/g, (code, name: string) => {
    const anchor = slug(textOf(name));
    if (anchors.has(anchor)) return code;
    anchors.add(anchor);
    return `<a class="row" id="${anchor}" href="#${anchor}">${code}</a>`;
  });
}

/**
 * Removes comments, and replaces the obsolete `<a name>` by an element that HTML 5 allows. A name
 * that is also the anchor of a heading needs no element.
 */
function cleanHtml(html: string, anchors: ReadonlySet<string>): string {
  return joinTypes(html)
    .replace(/<!--[\s\S]*?-->/g, "")
    .replace(/<a (?:name|id)="([^"]+)"><\/a>/g, (_, name: string) =>
      anchors.has(name) ? "" : `<span class="anchor" id="${name}"></span>`,
    );
}

function shorten(text: string): string {
  const line = text.replace(/\s+/g, " ").trim();
  if (line.length <= DESCRIPTION_LENGTH) return line;
  return `${line.slice(0, line.lastIndexOf(" ", DESCRIPTION_LENGTH - 1))}…`;
}
