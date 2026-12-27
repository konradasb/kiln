//! Console sessions: commands after a prompt, and their output.
//!
//! The commands are marked, so that the copy button copies only them. The prompt cannot be
//! selected, so a manual selection does not contain it either.

import { escapeHtml } from "../html.ts";
import { highlight } from "./highlight.ts";

/** Returns a session as HTML. */
export function highlightConsole(session: string): string {
  const lines = session.split("\n");
  const rendered: string[] = [];
  while (lines.length > 0) {
    const line = lines.shift() ?? "";
    const prompt = /^[$#] (?=\S)/.exec(line)?.[0];
    if (prompt === undefined || isComment(line)) {
      rendered.push(`<span class="output">${escapeHtml(line)}</span>`);
      continue;
    }
    const command = [line.slice(prompt.length)];
    while (command.at(-1)?.endsWith("\\") && lines.length > 0) command.push(lines.shift() ?? "");
    const code = highlight(command.join("\n"), "bash");
    rendered.push(`<span class="prompt">${prompt}</span><span class="command">${code}</span>`);
  }
  return rendered.join("\n");
}

/** Metrics in the Prometheus format have comments that look like the prompt of root. */
function isComment(line: string): boolean {
  return /^# (HELP|TYPE) /.test(line);
}
