//! The projection of the exploded drawings, and the shapes that they consist of: boxes, rectangles
//! on the front of a box, and texts on a face.
//!
//! A position has three coordinates: along the long side of a box, across it, and upwards. The
//! first two axes go to the right on the drawing, one downwards and the other one upwards.

import { html, type Markup } from "../html.ts";

/** A box, by its position and size: along, across and upwards. */
export type Box = [x: number, y: number, z: number, length: number, depth: number, height: number];

/** A point on the drawing. */
export type Point = [number, number];

/** The parts of a unit along each horizontal axis that go sideways and downwards. */
export const [SIDEWAYS, DOWNWARDS] = [0.88, 0.37];

/** The faces of a drawing whose origin is at a point of the drawing. */
export class Projection {
  readonly origin: Point;
  /** The size of the texts. */
  readonly text: number;

  constructor(origin: Point, text: number) {
    this.origin = origin;
    this.text = text;
  }

  /** Returns the point on the drawing. */
  project(x: number, y: number, z: number): Point {
    const [left, top] = this.origin;
    return [left + SIDEWAYS * (x + y), top + DOWNWARDS * (x - y) - z];
  }

  /** Draws the three visible faces of a box. */
  box(className: string, [x, y, z, length, depth, height]: Box): Markup {
    const [right, back, upper] = [x + length, y + depth, z + height];
    const face = (name: string, corners: [number, number, number][]) =>
      html`<path class="${name}" d="${outline(corners.map((corner) => this.project(...corner)))}"/>`;
    return html`<g class="${className}">${face("top", [
      [x, y, upper],
      [right, y, upper],
      [right, back, upper],
      [x, back, upper],
    ])}${face("front", [
      [x, y, z],
      [right, y, z],
      [right, y, upper],
      [x, y, upper],
    ])}${face("end", [
      [right, y, z],
      [right, back, z],
      [right, back, upper],
      [right, y, upper],
    ])}</g>`;
  }

  /** Draws a rectangle on the front of a box whose front is at the origin of the depth. */
  tile(className: string, x: number, length: number, z: number, height: number): Markup {
    const corners = [
      this.project(x, 0, z),
      this.project(x + length, 0, z),
      this.project(x + length, 0, z + height),
      this.project(x, 0, z + height),
    ];
    return html`<path class="${className}" d="${outline(corners)}"/>`;
  }

  /** Writes on the front of a box. The height is that of the middle of the text. */
  writeOnFront(label: string, x: number, z: number, anchor = "start"): Markup {
    const [left, baseline] = this.project(x, 0, z);
    return html`<text transform="matrix(${SIDEWAYS} ${DOWNWARDS} 0 1 ${round(left)} ${round(baseline + this.text * 0.35)})" text-anchor="${anchor}">${label}</text>`;
  }

  /** Writes on the end of a box, around a point of it. */
  writeOnEnd(className: string, label: string, x: number, y: number, z: number): Markup {
    const [left, baseline] = this.project(x, y, z);
    return html`<text class="${className}" transform="matrix(${SIDEWAYS} ${-DOWNWARDS} 0 1 ${round(left)} ${round(baseline + this.text * 0.28)})" text-anchor="middle">${label}</text>`;
  }

  /** Returns the lines of a grid on a horizontal rectangle, as the data of a path. */
  grid(
    [x, y, z]: [number, number, number],
    [length, depth]: [number, number],
    [columns, rows]: [number, number],
  ): string {
    const line = (from: Point, to: Point) => outline([from, to], false);
    const steps = (count: number, size: number) =>
      Array.from({ length: count + 1 }, (_, index) => (index * size) / count);
    return [
      ...steps(rows, depth).map((across) =>
        line(this.project(x, y + across, z), this.project(x + length, y + across, z)),
      ),
      ...steps(columns, length).map((along) =>
        line(this.project(x + along, y, z), this.project(x + along, y + depth, z)),
      ),
    ].join("");
  }
}

/** Returns the data of a path through some points. */
export function outline(points: readonly Point[], isClosed = true): string {
  return `M${points.map(([x, y]) => `${round(x)} ${round(y)}`).join("L")}${isClosed ? "Z" : ""}`;
}

/** Rounds a coordinate to a tenth. */
export function round(value: number): number {
  return Math.round(value * 10) / 10;
}
