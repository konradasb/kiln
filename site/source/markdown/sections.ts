//! Parts of a Markdown file, for pages that contain only some of its sections.

import GithubSlugger from "github-slugger";
import { marked, type Token, type Tokens } from "marked";
import type { DocumentPage } from "../documents/catalogue.ts";
import { textOf } from "../html.ts";
import type { Heading } from "./headings.ts";

/** Returns the anchors in each section of the second level, by its heading. */
export function anchorsBySection(markdown: string): Map<string, string[]> {
  const slugger = new GithubSlugger();
  const sections = new Map<string, string[]>();
  let anchors: string[] = [];
  for (const token of marked.lexer(markdown)) {
    if (token.type !== "heading") continue;
    const { depth, text, tokens = [] } = token as Tokens.Heading;
    if (depth <= 2) {
      anchors = [];
      sections.set(text, anchors);
    }
    anchors.push(slugger.slug(textOf(marked.Parser.parseInline(tokens))));
  }
  return sections;
}

/**
 * Returns the tokens of the sections that a page contains, or all tokens.
 *
 * The heading of the first section becomes the title of the page, and the headings below it move up
 * by one level.
 */
export function selectSections(
  tokens: Token[],
  headings: Map<Token, Heading>,
  { only, source, title }: DocumentPage,
): Token[] {
  if (only === undefined) return tokens;
  return only.flatMap((name, position) => {
    const start = tokens.findIndex((token) => isSection(token) && token.text === name);
    if (start < 0) throw new Error(`${source} has no section "${name}"`);
    const length = tokens.slice(start + 1).findIndex(isSection);
    const section = tokens.slice(start, length < 0 ? undefined : start + 1 + length);
    if (position > 0) return section;
    for (const token of section) {
      const heading = headings.get(token);
      if (heading !== undefined) headings.set(token, { ...heading, depth: heading.depth - 1 });
    }
    const [first] = section;
    const heading = first && headings.get(first);
    if (first && heading) headings.set(first, { ...heading, text: title ?? heading.text });
    return section;
  });
}

function isSection(token: Token): token is Tokens.Heading {
  return token.type === "heading" && (token as Tokens.Heading).depth <= 2;
}
