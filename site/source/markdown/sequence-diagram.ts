//! Sequence diagrams in the syntax of Mermaid: participants, messages, notes and blocks.

import { escapeHtml } from "../html.ts";

type Step =
  | { kind: "message"; from: number; to: number; text: string; dashed: boolean }
  | { kind: "note"; first: number; last: number; text: string }
  | { kind: "block"; text: string }
  | { kind: "end" };

/** A parsed diagram. The participants of its steps are positions in the list. */
export interface Sequence {
  participants: string[];
  steps: Step[];
}

const LETTER_WIDTH = 7;
const LINE_HEIGHT = 18;
const MARGIN = 12;
const HEAD_HEIGHT = 36;
const NOTE_PADDING = 10;
/** The longest line of a note, in letters. */
const NOTE_LETTERS = 30;

/** Parses a diagram. An unknown statement is an error, because the drawing would lack it. */
export function parseSequence(source: string): Sequence {
  const names: string[] = [];
  const participants: string[] = [];
  const steps: Step[] = [];
  const position = (name: string): number => {
    if (!names.includes(name)) {
      names.push(name);
      participants.push(name);
    }
    return names.indexOf(name);
  };

  for (const line of source
    .split("\n")
    .slice(1)
    .map((text) => text.trim())) {
    if (line === "" || line.startsWith("%%")) continue;
    const participant = /^(?:participant|actor) (\S+)(?: as (.+))?$/.exec(line);
    const message = /^(\w+)(--?)>>?(\w+): *(.+)$/.exec(line);
    const note = /^Note over (\w+)(?:, *(\w+))?: *(.+)$/i.exec(line);
    const block = /^(loop|opt|alt|par|critical)\b *(.*)$/.exec(line);
    if (participant) {
      participants[position(participant[1] ?? "")] = participant[2] ?? participant[1] ?? "";
    } else if (message) {
      const [, from = "", dash, to = "", text = ""] = message;
      const ends = { from: position(from), to: position(to) };
      steps.push({ kind: "message", ...ends, text, dashed: dash === "--" });
    } else if (note) {
      const [, first = "", last = first, text = ""] = note;
      steps.push({ kind: "note", first: position(first), last: position(last), text });
    } else if (block) {
      steps.push({ kind: "block", text: `${block[1]} ${block[2]}` });
    } else if (line === "end") {
      steps.push({ kind: "end" });
    } else {
      throw new Error(`Unknown statement in a sequence diagram: ${line}`);
    }
  }
  return { participants, steps };
}

/** Draws a diagram as an SVG image. The name makes the ID of the arrowhead unique in the page. */
export function drawSequence({ participants, steps }: Sequence, name: string): string {
  const gap = widestMessage(steps) + 48;
  const side = widestNote(steps) / 2 + 2 * MARGIN;
  const centre = (participant: number) => side + participant * gap;
  const width = 2 * side + (participants.length - 1) * gap;

  const shapes: string[] = [];
  const blocks: number[] = [];
  let y = HEAD_HEIGHT + 16;
  for (const step of steps) {
    if (step.kind === "message") {
      y += 36;
      shapes.push(drawMessage(centre(step.from), centre(step.to), y, step.text, step.dashed, name));
    } else if (step.kind === "note") {
      const lines = wrap(step.text);
      const height = lines.length * LINE_HEIGHT + NOTE_PADDING;
      const middle = (centre(step.first) + centre(step.last)) / 2;
      const noteWidth = widthOf(lines) + 24 + centre(step.last) - centre(step.first);
      shapes.push(drawNote(middle, y + 16, noteWidth, height, lines));
      y += 16 + height;
    } else if (step.kind === "block") {
      y += 20;
      blocks.push(y);
      shapes.push(
        `<text class="block-label" x="${MARGIN + 10}" y="${y + 18}">${escapeHtml(step.text)}</text>`,
      );
      y += 14;
    } else {
      const top = blocks.pop() ?? 0;
      y += 16;
      const size = `width="${width - 2 * MARGIN}" height="${y - top}"`;
      shapes.unshift(`<rect class="block" x="${MARGIN}" y="${top}" ${size} rx="3"/>`);
    }
  }
  const height = y + 24;

  const lifelines = participants.map((label, index) => {
    const x = centre(index);
    const headWidth = label.length * LETTER_WIDTH + 36;
    return (
      `<path class="lifeline" d="M${x} ${HEAD_HEIGHT}V${height}"/>` +
      `<rect class="head" x="${x - headWidth / 2}" y="1" width="${headWidth}" height="${HEAD_HEIGHT - 1}" rx="3"/>` +
      `<text class="head-label" x="${x}" y="24">${escapeHtml(label)}</text>`
    );
  });
  const description = `Sequence between ${participants.join(" and ")}: ${describe(steps)}`;
  return (
    `<svg class="sequence" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" role="img" aria-label="${escapeHtml(description)}">` +
    `<defs><marker id="${name}-arrow" markerWidth="9" markerHeight="8" refX="8" refY="4" orient="auto"><path d="M0 0 9 4 0 8Z"/></marker></defs>` +
    `${lifelines.join("")}${shapes.join("")}</svg>`
  );
}

function drawMessage(
  from: number,
  to: number,
  y: number,
  text: string,
  dashed: boolean,
  name: string,
): string {
  const line = dashed ? ' stroke-dasharray="4 4"' : "";
  return (
    `<text class="message-label" x="${(from + to) / 2}" y="${y - 8}">${escapeHtml(text)}</text>` +
    `<path class="message" d="M${from} ${y}H${to}"${line} marker-end="url(#${name}-arrow)"/>`
  );
}

function drawNote(
  centre: number,
  top: number,
  width: number,
  height: number,
  lines: string[],
): string {
  const text = lines.map((line, index) => {
    const y = top + NOTE_PADDING / 2 + 13 + index * LINE_HEIGHT;
    return `<text class="note-label" x="${centre}" y="${y}">${escapeHtml(line)}</text>`;
  });
  const left = centre - width / 2;
  return `<rect class="note" x="${left}" y="${top}" width="${width}" height="${height}" rx="3"/>${text.join("")}`;
}

function describe(steps: readonly Step[]): string {
  return steps.map((step) => ("text" in step ? step.text : "end of the block")).join("; ");
}

function widestMessage(steps: readonly Step[]): number {
  return widthOf(steps.flatMap((step) => (step.kind === "message" ? [step.text] : [])));
}

function widestNote(steps: readonly Step[]): number {
  return widthOf(steps.flatMap((step) => (step.kind === "note" ? wrap(step.text) : []))) + 24;
}

function widthOf(lines: readonly string[]): number {
  return Math.max(12, ...lines.map((line) => line.length)) * LETTER_WIDTH;
}

function wrap(text: string): string[] {
  const lines = [""];
  for (const word of text.split(" ")) {
    const line = lines.at(-1) ?? "";
    if (line !== "" && line.length + word.length >= NOTE_LETTERS) lines.push(word);
    else lines[lines.length - 1] = `${line} ${word}`.trim();
  }
  return lines;
}
