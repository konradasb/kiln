//! Mermaid diagrams, drawn at build time.
//!
//! Mermaid itself needs a browser and is a script of several megabytes. A library without these
//! requirements draws the diagrams, except for sequence diagrams: its labels overlap the lifelines,
//! so `sequence-diagram.ts` draws those.

import { renderMermaidSVG } from "beautiful-mermaid";
import { drawSequence, parseSequence } from "./sequence-diagram.ts";

/** The colours of the library, as references to those of the style sheet. */
const COLOURS = {
  bg: "var(--paper)",
  fg: "var(--ink)",
  line: "var(--ink-soft)",
  accent: "var(--ink)",
  muted: "var(--ink-soft)",
  surface: "var(--slab)",
  border: "var(--field-line)",
};

/** Draws a diagram. The name must be unique in the page. */
export function renderDiagram(source: string, name: string): string {
  const drawing = source.startsWith("sequenceDiagram")
    ? drawSequence(parseSequence(source), name)
    : adapt(renderMermaidSVG(source, COLOURS), name);
  return `<figure class="diagram">${drawing}</figure>\n`;
}

/** Removes the web font that the library requests from Google, and makes the IDs unique. */
function adapt(svg: string, name: string): string {
  return svg
    .replace(/@import url\([^)]*\);/, "")
    .replace(/text \{ font-family:[^}]*\}/, "")
    .replace(/ id="/g, ` id="${name}-`)
    .replace(/url\(#/g, `url(#${name}-`);
}
