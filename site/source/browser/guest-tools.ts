//! Programs that look like tools and games in a terminal.

import { atRate, below, level, type Program } from "./guest-picture.ts";

/** A game of Pong between two players of equal strength. */
export const pong: Program = (picture) => {
  const { columns, rows } = picture;
  const size = Math.max(4, Math.round(rows * 0.32));
  const ball = { x: columns / 2, y: rows * 0.3, right: 0.95, down: 0.52 };
  const players = [rows / 2, rows / 2];
  return atRate(36, () => {
    ball.x += ball.right;
    ball.y += ball.down;
    if (ball.y <= 1 || ball.y >= rows - 3) ball.down *= -1;
    if (ball.x <= 4 || ball.x >= columns - 6) ball.right *= -1;
    picture.clear();
    for (let row = 1; row < rows; row += 4) picture.box(Math.floor(columns / 2), row, 1, 2, 0.5);
    for (const [index, place] of players.entries()) {
      const isTurn = index === 0 ? ball.right < 0 : ball.right > 0;
      const next = place + Math.max(-0.6, Math.min(0.6, ball.y - place)) * (isTurn ? 1 : 0.25);
      players[index] = Math.max(size / 2 + 1, Math.min(rows - size / 2 - 1, next));
      const x = index === 0 ? 2 : columns - 4;
      picture.box(x, Math.round((players[index] ?? 0) - size / 2), 2, size, 1);
    }
    picture.box(Math.round(ball.x), Math.round(ball.y), 2, 2, 1);
  });
};

/** A shell sort of bars, which are shuffled again at the end. */
export const sort: Program = (picture, random) => {
  const { columns, rows } = picture;
  const count = Math.floor(columns / 2);
  const values = Array.from({ length: count }, (_, index) => ((index + 1) / count) * (rows - 3));
  const swap = (one: number, other: number) => {
    [values[one], values[other]] = [values[other] ?? 0, values[one] ?? 0];
  };
  function* sorting(): Generator<number, never> {
    for (;;) {
      for (let index = count - 1; index > 0; index--) swap(index, below(random, index + 1));
      for (let gap = Math.floor(count / 2); gap > 0; gap = Math.floor(gap / 2)) {
        for (let start = gap; start < count; start++) {
          for (let index = start; index >= gap; index -= gap) {
            yield index;
            if ((values[index - gap] ?? 0) <= (values[index] ?? 0)) break;
            swap(index, index - gap);
          }
        }
      }
      for (let wait = 0; wait < 60; wait++) yield -1;
    }
  }
  const steps = sorting();
  return atRate(48, () => {
    const current = steps.next().value;
    picture.clear();
    for (const [index, value] of values.entries()) {
      const height = Math.max(1, Math.round(value));
      picture.box(index * 2, rows - height, index === current ? 2 : 1, height, 0.95);
    }
  });
};

/** The load of processors as bars, and a list of processes. */
export const htop: Program = (picture, random) => {
  const { columns, rows } = picture;
  const processors = Math.max(2, Math.floor(rows / 5));
  const loads = Array.from({ length: processors }, () => random());
  const list = Array.from({ length: rows }, () => 0.2 + random() * 0.5);
  return atRate(8, () => {
    picture.clear();
    for (const [index, load] of loads.entries()) {
      const next = level(load + (random() - 0.5) * 0.35);
      loads[index] = next;
      picture.box(1, 1 + index * 2, Math.round((columns - 3) * next), 1, 1);
      picture.set(columns - 2, 1 + index * 2, 1);
    }
    if (random() < 0.5) list.unshift(list.splice(below(random, list.length), 1)[0] ?? 0);
    for (let row = processors * 2 + 2, index = 0; row < rows - 1; row += 2, index++) {
      picture.box(1, row, 3, 1, 0.45);
      picture.box(6, row, Math.round((columns - 8) * (list[index] ?? 0)), 1, 0.45);
    }
  });
};

/** A log whose newest line is at the bottom. */
export const tail: Program = (picture, random) => {
  const { columns, rows, levels } = picture;
  let wait = 0;
  const step = () => {
    wait -= 1;
    if (wait > 0) return;
    // Lines arrive in bursts.
    wait = random() < 0.75 ? 1 : 3 + below(random, 6);
    levels.copyWithin(0, 2 * columns);
    levels.fill(0, (rows - 2) * columns);
    const words = 1 + below(random, 3);
    let column = 6;
    picture.box(1, rows - 2, 4, 1, 0.4);
    for (let word = 0; word < words; word++) {
      const length = 2 + below(random, Math.max(2, Math.floor(columns / 3)));
      picture.box(column, rows - 2, Math.min(length, columns - 1 - column), 1, 0.9);
      column += length + 1;
    }
  };
  for (let count = 0; count < rows * 3; count++) step();
  return atRate(9, step);
};

/** Characters that fall, with a trail. */
export const rain: Program = (picture, random) => {
  const { columns, rows } = picture;
  const drops = Array.from({ length: Math.ceil(columns / 2) }, () => ({
    offset: random() * 60,
    speed: 7 + random() * 11,
    length: rows * (0.4 + random() * 0.6),
  }));
  return (seconds) => {
    picture.clear();
    for (const [index, { offset, speed, length }] of drops.entries()) {
      const head = ((seconds * speed + offset) % (rows + length)) - 1;
      for (let row = Math.max(0, Math.ceil(head - length)); row <= head; row++) {
        const age = (head - row) / length;
        // The dots of a trail differ like characters do.
        const shape = 0.6 + 0.4 * Math.sin(row * 7.3 + index * 3.1 + Math.floor(seconds * 4));
        picture.set(index * 2, row, age < 0.06 ? 1 : level((1 - age) * 0.75 * shape));
      }
    }
  };
};

/** The screen of an oscilloscope with two waves. */
export const scope: Program = (picture) => (seconds) => {
  picture.clear();
  const { columns, rows } = picture;
  for (let x = 0; x < columns; x += 4) picture.set(x, Math.floor(rows / 2), 0.35);
  const wave = (x: number) => {
    const place = (x / rows) * 2.4 - seconds * 5;
    return (
      (Math.sin(place) + 0.5 * Math.sin(place * 2.1 + seconds)) *
      (0.7 + 0.3 * Math.sin(seconds * 0.7))
    );
  };
  const height = (value: number) => rows / 2 + value * rows * 0.26;
  for (let x = 1; x < columns; x++) {
    picture.line([x - 1, height(wave(x - 1))], [x, height(wave(x))], 0.95);
    picture.set(x, height(-wave(x * 0.6)), 0.4);
  }
};

/** A clock with a hand for the seconds, which runs much faster than a real one. */
export const clock: Program = (picture) => (seconds) => {
  picture.clear();
  const middle = [picture.columns / 2, picture.rows / 2] as const;
  const radius = Math.min(...middle) - 1.5;
  const at = (turns: number, share: number) =>
    [
      middle[0] + Math.sin(turns * 2 * Math.PI) * radius * share,
      middle[1] - Math.cos(turns * 2 * Math.PI) * radius * share,
    ] as const;
  for (let mark = 0; mark < 60; mark++) picture.set(...at(mark / 60, 1), mark % 5 === 0 ? 1 : 0.3);
  picture.line(middle, at(seconds / 60, 0.5), 1);
  picture.line(middle, at(seconds / 12, 0.78), 0.8);
};

/** The directions in which the snake moves. */
const DIRECTIONS = [
  [1, 0],
  [0, 1],
  [-1, 0],
  [0, -1],
] as const;

/** A game of Snake that plays itself. */
export const snake: Program = (picture, random) => {
  const [columns, rows] = [Math.floor(picture.columns / 2), Math.floor(picture.rows / 2)];
  let body: number[] = [];
  let food = 0;
  const step = () => {
    const [head] = body;
    if (head === undefined) {
      body = [Math.floor(rows / 2) * columns + 2];
      food = below(random, columns * rows);
      return;
    }
    const [x, y] = [head % columns, Math.floor(head / columns)];
    const [foodX, foodY] = [food % columns, Math.floor(food / columns)];
    const free = DIRECTIONS.map(([right, down]) => [x + right, y + down] as const)
      .filter(([left, top]) => left >= 0 && left < columns && top >= 0 && top < rows)
      .filter(([left, top]) => !body.includes(top * columns + left));
    const distance = ([left, top]: readonly [number, number]) =>
      Math.abs(left - foodX) + Math.abs(top - foodY);
    const next = free.sort((one, other) => distance(one) - distance(other))[0];
    if (next === undefined) {
      body = [];
      return;
    }
    const place = next[1] * columns + next[0];
    body.unshift(place);
    if (place === food) food = below(random, columns * rows);
    else if (body.length > 5) body.pop();
  };
  for (let count = 0; count < 200; count++) step();
  return atRate(11, () => {
    step();
    picture.clear();
    for (const place of body) {
      picture.box((place % columns) * 2, Math.floor(place / columns) * 2, 2, 2, 0.85);
    }
    picture.box((food % columns) * 2, Math.floor(food / columns) * 2, 2, 2, 0.35);
  });
};

/** The mark of Kiln, three dots for each of its units, without the gaps. */
const MARK = [
  "############",
  "############",
  "..........##",
  "########..##",
  "########..##",
  "......##..##",
  "#####.##..##",
  "#####.##..##",
  "#####.##..##",
  "#####.##..##",
  "#####.##..##",
];

/** A screen saver: the mark of Kiln, which bounces off the edges. */
export const screensaver: Program = (picture) => {
  const [width, height] = [picture.columns - (MARK[0]?.length ?? 0), picture.rows - MARK.length];
  const bounce = (way: number, length: number) =>
    length <= 0 ? 0 : length - Math.abs((way % (2 * length)) - length);
  return (seconds) => {
    picture.clear();
    const [left, top] = [bounce(seconds * 15, width), bounce(seconds * 9.5, height)];
    for (const [row, dots] of MARK.entries()) {
      for (const [column, dot] of [...dots].entries()) {
        if (dot === "#") picture.set(Math.floor(left) + column, Math.floor(top) + row, 0.95);
      }
    }
  };
};
