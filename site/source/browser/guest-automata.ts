//! Programs in which simple rules create a pattern.

import { atRate, below, level, type Program } from "./guest-picture.ts";

/** The fire of Doom: heat rises, and cools down on its way. */
export const fire: Program = (picture, random) => {
  const { columns, rows, levels } = picture;
  const step = () => {
    for (let column = 0; column < columns; column++) {
      levels[(rows - 1) * columns + column] = 0.75 + random() * 0.25;
      for (let row = 1; row < rows; row++) {
        const heat = levels[row * columns + column] ?? 0;
        const beside = (column + below(random, 3) - 1 + columns) % columns;
        levels[(row - 1) * columns + beside] = level(heat - (random() * 2.3) / rows);
      }
    }
  };
  // The first picture has flames of full height.
  for (let count = 0; count < rows; count++) step();
  return atRate(24, step);
};

/** The number of dots along a cell of the Game of Life. */
const CELL = 2;

/** The number of generations after which a new population starts. */
const GENERATIONS = 150;

/** Conway's Game of Life. */
export const life: Program = (picture, random) => {
  const [columns, rows] = [Math.ceil(picture.columns / CELL), Math.ceil(picture.rows / CELL)];
  let cells: boolean[] = [];
  let generation = 0;
  const isAlive = (column: number, row: number) =>
    cells[((row + rows) % rows) * columns + ((column + columns) % columns)] === true;
  const survives = (_: unknown, index: number) => {
    const [column, row] = [index % columns, Math.floor(index / columns)];
    let neighbours = 0;
    for (const down of [-1, 0, 1]) {
      for (const right of [-1, 0, 1]) {
        if ((down !== 0 || right !== 0) && isAlive(column + right, row + down)) neighbours += 1;
      }
    }
    return neighbours === 3 || (neighbours === 2 && isAlive(column, row));
  };
  return atRate(11, () => {
    cells =
      generation % GENERATIONS === 0
        ? Array.from({ length: columns * rows }, () => random() < 0.3)
        : cells.map(survives);
    generation += 1;
    picture.clear();
    for (const [index, isCell] of cells.entries()) {
      if (isCell) {
        picture.box((index % columns) * CELL, Math.floor(index / columns) * CELL, CELL, CELL, 0.8);
      }
    }
  });
};

/** Wolfram's rule 30, one generation in each line. */
export const rule30: Program = (picture) => {
  const { columns, rows, levels } = picture;
  // The pattern is wider than the picture, so that its edges stay outside.
  const width = columns + 2 * rows;
  let line = Array.from({ length: width }, (_, index) => index === Math.floor(width / 2));
  const step = () => {
    levels.copyWithin(0, columns);
    for (let column = 0; column < columns; column++) {
      levels[(rows - 1) * columns + column] = line[column + rows] ? 0.8 : 0;
    }
    const at = (index: number) => line[(index + width) % width] === true;
    line = line.map((_, index) => at(index - 1) !== (at(index) || at(index + 1)));
  };
  for (let count = 0; count < rows; count++) step();
  return atRate(12, step);
};

/** Langton's ant, which turns at each cell and changes its colour. */
export const ant: Program = (picture) => {
  const { columns, rows, levels } = picture;
  let [column, row, direction] = [Math.floor(columns / 2), Math.floor(rows / 2), 0];
  const step = () => {
    const index = row * columns + column;
    const isInk = (levels[index] ?? 0) > 0;
    direction = (direction + (isInk ? 3 : 1)) % 4;
    levels[index] = isInk ? 0 : 0.8;
    column = (column + ([0, 1, 0, -1][direction] ?? 0) + columns) % columns;
    row = (row + ([-1, 0, 1, 0][direction] ?? 0) + rows) % rows;
  };
  for (let count = 0; count < 1500; count++) step();
  return atRate(240, step);
};

/** The iterations after which a point belongs to the Mandelbrot set. */
const ITERATIONS = 48;

/** The seconds of a dive into the Mandelbrot set. */
const DIVE = 16;

/** A dive into the Mandelbrot set, which starts again at its end. */
export const mandelbrot: Program = (picture) => {
  const { columns, rows } = picture;
  let seconds = 0;
  const draw = atRate(12, () => {
    seconds += 1 / 12;
    const place = 0.5 - 0.5 * Math.cos((seconds / DIVE) * Math.PI);
    const scale = (2.6 * 0.0035 ** place) / rows;
    picture.fill((column, row) => {
      const real = -0.743643 + (column - columns / 2) * scale;
      const imaginary = 0.131825 + (row - rows / 2) * scale;
      let [x, y, count] = [0, 0, 0];
      while (count < ITERATIONS && x * x + y * y < 4) {
        [x, y] = [x * x - y * y + real, 2 * x * y + imaginary];
        count += 1;
      }
      return count === ITERATIONS ? 1 : ((count % 12) / 12) * 0.55;
    });
  });
  return draw;
};

/** Rings from drops that fall into water. */
export const ripples: Program = (picture, random) => {
  const { columns, rows } = picture;
  const drops = Array.from({ length: 4 }, (_, index) => ({
    x: random() * columns,
    y: random() * rows,
    start: index * 0.8,
  }));
  return (seconds) => {
    picture.fill((x, y) => {
      let height = 0;
      for (const drop of drops) {
        const radius = ((seconds + drop.start) % 3.2) * rows * 0.4;
        const distance = Math.hypot(x - drop.x, y - drop.y) - radius;
        const strength = 1 - radius / (rows * 1.3);
        height += Math.exp(-(distance * distance) / 3.5) * strength;
      }
      return level(height);
    });
  };
};
