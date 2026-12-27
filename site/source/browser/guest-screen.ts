//! The screen of one guest: a canvas that shows the picture of its program. A crash replaces the
//! picture for a moment, and then the program continues from its snapshot.

import { Picture, type Program, seeded } from "./guest-picture.ts";

/** The number of cells along a unit of the wall. */
const CELLS = 28;

/** The smallest cell in pixels of the page. */
const SMALLEST_CELL = 3.6;

/** The time for which a crashed guest shows the last line of its kernel, in seconds. */
export const PANIC_SECONDS = 1.9;

/** The time for which the screen is empty before the restored guest runs, in seconds. */
const EMPTY_SECONDS = 0.12;

/** The screen of a guest. */
export class GuestScreen {
  readonly tile: HTMLElement;
  readonly #canvas: HTMLCanvasElement;
  readonly #context: CanvasRenderingContext2D | null;
  readonly #program: Program;
  readonly #seed: number;
  #picture = new Picture(1, 1);
  #draw: (seconds: number) => void = () => {};
  /** The time since the start of the program, and the time until the guest runs. */
  #running = 0;
  #waiting: number;
  #isCrashed = false;

  constructor(tile: HTMLElement, canvas: HTMLCanvasElement, program: Program, seed: number) {
    this.tile = tile;
    this.#canvas = canvas;
    this.#context = canvas.getContext("2d");
    this.#program = program;
    this.#seed = seed;
    this.#waiting = 0;
    this.resize();
  }

  /** Whether the guest is crashed. */
  get isCrashed(): boolean {
    return this.#isCrashed;
  }

  /** Adapts the picture to the size of the tile. The program starts again, if this changes. */
  resize(): void {
    const { width, height } = this.#canvas.getBoundingClientRect();
    const wall = this.tile.parentElement?.getBoundingClientRect().width ?? width;
    const units = Number(this.tile.parentElement?.dataset["columns"] ?? 1);
    const cell = Math.max(SMALLEST_CELL, wall / units / CELLS);
    const columns = Math.max(1, Math.round(width / cell));
    const rows = Math.max(1, Math.round(height / cell));
    this.#canvas.width = Math.round(width * window.devicePixelRatio);
    this.#canvas.height = Math.round(height * window.devicePixelRatio);
    if (columns !== this.#picture.columns || rows !== this.#picture.rows) {
      this.#picture = new Picture(columns, rows);
      this.#restore();
      this.#draw(this.#running);
    }
    this.#paint();
  }

  /** Keeps the screen dark for some seconds. */
  startAfter(seconds: number): void {
    this.#waiting = seconds;
    this.#show("dark");
  }

  /** Ends the guest with a panic of its kernel. */
  crash(): void {
    if (this.#isCrashed || this.#waiting > 0) return;
    this.#isCrashed = true;
    this.#waiting = PANIC_SECONDS + EMPTY_SECONDS;
    this.#show("panic");
  }

  /** Advances the guest by some seconds, and paints its screen. */
  advance(seconds: number): void {
    if (this.#waiting > 0) {
      this.#waiting -= seconds;
      if (this.#waiting > 0) {
        if (this.#isCrashed && this.#waiting < EMPTY_SECONDS) this.#show("dark");
        return;
      }
      if (this.#isCrashed) this.#restore();
      this.#isCrashed = false;
      this.#show("");
    }
    this.#running += seconds;
    this.#draw(this.#running);
    this.#paint();
  }

  #restore(): void {
    this.#picture.clear();
    this.#draw = this.#program(this.#picture, seeded(this.#seed));
    this.#running = 0;
  }

  #show(state: "" | "dark" | "panic"): void {
    this.tile.dataset["state"] = state;
  }

  #paint(): void {
    const context = this.#context;
    if (context === null) return;
    const { width, height } = this.#canvas;
    const { columns, rows, levels } = this.#picture;
    const [across, down] = [width / columns, height / rows];
    context.clearRect(0, 0, width, height);
    // One path for all dots: thousands of small ones would take several frames.
    const path = new Path2D();
    for (let row = 0; row < rows; row++) {
      for (let column = 0; column < columns; column++) {
        const level = levels[row * columns + column] ?? 0;
        if (level < 0.04) continue;
        // The area of a dot is its level. A full one leaves a gap to the next one.
        const side = Math.sqrt(level) * 0.94;
        const [left, top] = [column + (1 - side) / 2, row + (1 - side) / 2];
        path.rect(left * across, top * down, side * across, side * down);
      }
    }
    context.fillStyle = getComputedStyle(this.#canvas).color;
    context.fill(path);
  }
}
