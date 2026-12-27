//! Headings of a document: their anchors, which are the same as on GitHub, and the table of
//! contents.

import GithubSlugger from "github-slugger";
import type { Token, Tokens } from "marked";
import { textOf } from "../html.ts";

/** An entry of the table of contents. */
export interface Heading {
  depth: number;
  anchor: string;
  text: string;
  /** What an error code means, which its heading does not say. */
  meaning?: string;
}

/** The deepest headings that the table of contents shows. */
const DEEPEST = 3;

/** Collects the headings of a document. Every heading gets an anchor, as on GitHub. */
export function findHeadings(
  tokens: readonly Token[],
  renderInline: (tokens: Token[]) => string,
): Map<Token, Heading> {
  const slugger = new GithubSlugger();
  const headings = new Map<Token, Heading>();
  tokens.forEach((token, index) => {
    if (token.type !== "heading") return;
    const heading = token as Tokens.Heading;
    const text = textOf(renderInline(heading.tokens));
    const meaning = /^KILN-E\d+$/.test(text) ? meaningAfter(tokens, index) : undefined;
    headings.set(token, {
      depth: heading.depth,
      anchor: slugger.slug(text),
      text,
      ...(meaning !== undefined && { meaning }),
    });
  });
  return headings;
}

/** Returns the headings for the table of contents. */
export function tableOfContents(headings: Iterable<Heading>): Heading[] {
  return [...headings].filter(({ depth }) => depth > 1 && depth <= DEEPEST);
}

/** The page of error codes has the meaning of each code in bold after its heading. */
function meaningAfter(tokens: readonly Token[], index: number): string | undefined {
  const next = tokens.slice(index + 1).find(({ type }) => type !== "space");
  return next === undefined ? undefined : /^\*\*(.+?)\*\*/s.exec(next.raw)?.[1]?.replace("\n", " ");
}
