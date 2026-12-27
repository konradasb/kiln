//! What the programs of the guests on the first screen draw on: a grid of ink dots of any size.

/** A picture of dots. A level is the size of a dot, from 0 for none to 1 for a full cell. */
export class Picture {
  readonly columns: number;
  readonly rows: number;
  readonly levels: Float32Array;

  constructor(columns: number, rows: number) {
    this.columns = columns;
    this.rows = rows;
    this.levels = new Float32Array(columns * rows);
  }

  clear(): void {
    this.levels.fill(0);
  }

  /** Sets a dot. A dot outside the picture has no effect. */
  set(x: number, y: number, level = 1): void {
    const [column, row] = [Math.round(x), Math.round(y)];
    if (column < 0 || column >= this.columns || row < 0 || row >= this.rows) return;
    this.levels[row * this.columns + column] = level;
  }

  /** Sets every dot to the level that a function returns for it. */
  fill(level: (x: number, y: number) => number): void {
    for (let row = 0; row < this.rows; row++) {
      for (let column = 0; column < this.columns; column++) {
        this.levels[row * this.columns + column] = level(column, row);
      }
    }
  }

  /** Draws a rectangle. */
  box(x: number, y: number, width: number, height: number, level = 1): void {
    for (let row = 0; row < height; row++) {
      for (let column = 0; column < width; column++) this.set(x + column, y + row, level);
    }
  }

  /** Draws a straight line. */
  line([x0, y0]: Position, [x1, y1]: Position, level = 1): void {
    const steps = Math.max(1, Math.ceil(Math.max(Math.abs(x1 - x0), Math.abs(y1 - y0))));
    for (let step = 0; step <= steps; step++) {
      this.set(x0 + ((x1 - x0) * step) / steps, y0 + ((y1 - y0) * step) / steps, level);
    }
  }
}

/** A position in a picture. */
export type Position = readonly [x: number, y: number];

/** Returns a number from 0 to 1, without 1. */
export type Random = () => number;

/** Draws the picture of a moment, in seconds since the start. The moments only increase. */
export type Draw = (seconds: number) => void;

/** A program that a guest runs. */
export type Program = (picture: Picture, random: Random) => Draw;

/** Returns a generator that always returns the same numbers for a seed (mulberry32). */
export function seeded(seed: number): Random {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 2 ** 32;
  };
}

/** Calls a function at a constant rate, however often the picture is drawn. */
export function atRate(perSecond: number, step: () => void): Draw {
  let done = 0;
  return (seconds) => {
    const due = Math.floor(seconds * perSecond) + 1;
    for (; done < due; done++) step();
  };
}

/** Returns a whole number from 0 to a limit, without the limit. */
export function below(random: Random, limit: number): number {
  return Math.floor(random() * limit);
}

/** Limits a level to the range from 0 to 1. */
export function level(value: number): number {
  return Math.min(1, Math.max(0, value));
}
