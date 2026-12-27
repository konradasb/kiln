//! Syntax highlighting of code blocks at build time, so pages need no script for it.

import highlighter from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import go from "highlight.js/lib/languages/go";
import http from "highlight.js/lib/languages/http";
import ini from "highlight.js/lib/languages/ini";
import json from "highlight.js/lib/languages/json";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import typescript from "highlight.js/lib/languages/typescript";
import { escapeHtml } from "../html.ts";
import { highlightConsole } from "./console.ts";
import { highlightPromql } from "./promql.ts";

const LANGUAGES = { bash, dockerfile, go, http, ini, json, python, rust, typescript };

/** The names of languages in Markdown that differ from those of the highlighter. */
const ALIASES: Record<string, string> = {
  js: "typescript",
  sh: "bash",
  toml: "ini",
  ts: "typescript",
};

for (const [name, language] of Object.entries(LANGUAGES)) {
  highlighter.registerLanguage(name, language);
}

/** Returns code as HTML. Code in an unknown language stays plain. */
export function highlight(code: string, language: string): string {
  if (language === "console") return highlightConsole(code);
  if (language === "promql") return highlightPromql(code);
  const name = ALIASES[language] ?? language;
  if (highlighter.getLanguage(name) === undefined) return escapeHtml(code);
  return highlighter.highlight(code, { language: name }).value;
}
