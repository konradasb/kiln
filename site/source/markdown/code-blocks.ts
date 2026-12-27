//! Code blocks of the documentation that the main page shows, so that it has no code of its own.

import { marked, type Tokens } from "marked";
import { readRepositoryFile } from "../repository.ts";

/** A code block of a Markdown file. */
export interface CodeBlock {
  language: string;
  code: string;
}

/** Returns the code blocks below a heading, up to the next heading of the same or a higher level. */
export function codeBlocksOf(source: string, section: string): CodeBlock[] {
  const tokens = marked.lexer(readRepositoryFile(source));
  const start = tokens.findIndex((token) => token.type === "heading" && token.text === section);
  if (start < 0) throw new Error(`${source} has no section "${section}"`);
  const depth = (tokens[start] as Tokens.Heading).depth;
  const rest = tokens.slice(start + 1);
  const end = rest.findIndex((token) => token.type === "heading" && token.depth <= depth);
  return rest
    .slice(0, end < 0 ? undefined : end)
    .filter((token) => token.type === "code")
    .map((token) => ({
      language: (token as Tokens.Code).lang ?? "",
      code: (token as Tokens.Code).text,
    }));
}
