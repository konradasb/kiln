//! Programs that draw a scene in three dimensions, or a surface.

import { level, type Position, type Program } from "./guest-picture.ts";

/** Returns the sines and cosines of the angles of a circle, because the donut needs each of them often. */
function circle(steps: number): readonly (readonly [sine: number, cosine: number])[] {
  return Array.from({ length: steps }, (_, step) => {
    const angle = (step / steps) * 2 * Math.PI;
    return [Math.sin(angle), Math.cos(angle)] as const;
  });
}

/** A torus that turns, after the program of Andy Sloane. */
export const donut: Program = (picture) => {
  const { columns, rows } = picture;
  const depths = new Float32Array(columns * rows);
  const size = Math.min(columns, rows);
  const scale = size * 0.72;
  // As many points as are necessary for a surface without holes.
  const [around, along] = [circle(Math.ceil(size * 1.8)), circle(Math.ceil(size * 5))];
  return (seconds) => {
    picture.clear();
    depths.fill(0);
    const [a, b] = [1 + seconds * 0.9, 0.4 + seconds * 0.45];
    const [sinA, cosA, sinB, cosB] = [Math.sin(a), Math.cos(a), Math.sin(b), Math.cos(b)];
    for (const [sinT, cosT] of around) {
      const ring = 2 + cosT;
      for (const [sinP, cosP] of along) {
        const nearness = 1 / (sinP * ring * sinA + sinT * cosA + 6);
        const across = sinP * ring * cosA - sinT * sinA;
        const x = columns / 2 + scale * nearness * (cosP * ring * cosB - across * sinB);
        const y = rows / 2 + scale * nearness * (cosP * ring * sinB + across * cosB);
        const index = Math.floor(y) * columns + Math.floor(x);
        if (x < 0 || x >= columns || y < 0 || y >= rows) continue;
        if (nearness <= (depths[index] ?? 0)) continue;
        depths[index] = nearness;
        const light =
          (sinT * sinA - sinP * cosT * cosA) * cosB -
          sinP * cosT * sinA -
          sinT * cosA -
          cosP * cosT * sinB;
        picture.levels[index] = level(0.95 - Math.max(0, light) * 0.68);
      }
    }
  };
};

/** The edges of a cube, by the numbers of their corners. */
const EDGES = [0, 1, 2, 3, 4, 5, 6, 7].flatMap((corner) =>
  [1, 2, 4].filter((bit) => (corner & bit) === 0).map((bit) => [corner, corner | bit] as const),
);

/** A cube of wire that turns. */
export const cube: Program = (picture) => (seconds) => {
  picture.clear();
  const { columns, rows } = picture;
  const corners = [0, 1, 2, 3, 4, 5, 6, 7].map((corner): Position => {
    const [x, y, z] = [1, 2, 4].map((bit) => ((corner & bit) === 0 ? -1 : 1)) as [
      number,
      number,
      number,
    ];
    const [turn, tilt] = [seconds * 1.1, 0.6 + Math.sin(seconds * 0.5) * 0.3];
    const across = x * Math.cos(turn) - z * Math.sin(turn);
    const away = x * Math.sin(turn) + z * Math.cos(turn);
    const up = y * Math.cos(tilt) - away * Math.sin(tilt);
    const size =
      (Math.min(columns, rows) * 1.05) / (4 + y * Math.sin(tilt) + away * Math.cos(tilt));
    return [columns / 2 + across * size, rows / 2 + up * size];
  });
  for (const [from, to] of EDGES) {
    const [start, end] = [corners[from], corners[to]];
    if (start && end) picture.line(start, end, 0.8);
  }
};

/** A planet with bands of land, lit from the side. */
export const globe: Program = (picture) => (seconds) => {
  const { columns, rows } = picture;
  const radius = Math.min(columns, rows) * 0.42;
  picture.fill((column, row) => {
    const [x, y] = [(column + 0.5 - columns / 2) / radius, (row + 0.5 - rows / 2) / radius];
    const rest = 1 - x * x - y * y;
    if (rest < 0) return 0;
    const z = Math.sqrt(rest);
    const [longitude, latitude] = [Math.atan2(x, z) + seconds * 0.7, Math.asin(y)];
    const land =
      Math.sin(longitude * 2 + Math.sin(latitude * 3)) + Math.sin(longitude * 3 - latitude * 4);
    return level((land > 0.25 ? 0.85 : 0.2) * (0.45 + 0.75 * (z * 0.7 - x * 0.7)) + 0.06);
  });
};

/** A flight over a grid towards mountains and a sun. */
export const terrain: Program = (picture) => (seconds) => {
  const { columns, rows } = picture;
  const horizon = Math.round(rows * 0.56);
  const [middle, radius] = [columns / 2, rows * 0.4];
  picture.fill((x, y) => {
    if (y < horizon) {
      const place = x / rows;
      const mountain =
        rows *
        0.1 *
        (1.2 + Math.sin(place * 5) + 0.6 * Math.sin(place * 11 + 1)) *
        Math.min(1, Math.abs(x - middle) / (rows * 0.6));
      if (horizon - y <= mountain) return horizon - y > mountain - 1 ? 1 : 0.3;
      const [across, up] = [x - middle, y - (horizon - radius * 0.35)];
      if (Math.hypot(across, up) > radius) return 0;
      // The lower half of the sun has gaps, which move downwards.
      const gap = (up / radius + 1 - seconds * 0.12) * 5;
      return up > -radius * 0.2 && gap - Math.floor(gap) < 0.4 ? 0 : 0.92;
    }
    const nearness = (y - horizon + 0.6) / (rows - horizon);
    const away = 1.4 / nearness + seconds * 3;
    const across = (x - middle) / (rows * 0.24 * nearness);
    const isLine =
      away - Math.floor(away) < Math.min(0.5, 0.09 / nearness) ||
      Math.abs(across - Math.round(across)) < 0.045 / nearness;
    return isLine ? level(0.35 + nearness * 0.6) : 0;
  });
};

/** The number of cells between two pillars of the hall. */
const PILLARS = 3;

/** A walk through a hall of pillars, drawn with one ray for each column. */
export const maze: Program = (picture) => (seconds) => {
  const { columns, rows } = picture;
  const turn = Math.sin(seconds * 0.35) * 0.9;
  const [startX, startY] = [seconds * 0.9, 1.9];
  picture.clear();
  for (let column = 0; column < columns; column++) {
    const angle = turn + Math.atan(((column + 0.5) / columns - 0.5) * 1.5);
    const [stepX, stepY] = [Math.cos(angle), Math.sin(angle)];
    let distance = 0.1;
    let isSide = false;
    while (distance < 14) {
      const [x, y] = [startX + stepX * distance, startY + stepY * distance];
      const [cellX, cellY] = [Math.floor(x), Math.floor(y)];
      if (cellX % PILLARS === 0 && ((cellY % PILLARS) + PILLARS) % PILLARS === 0) {
        const [insideX, insideY] = [x - cellX, y - cellY];
        isSide = Math.min(insideX, 1 - insideX) < Math.min(insideY, 1 - insideY);
        break;
      }
      distance += 0.035;
    }
    const height = Math.min(rows, (rows * 0.95) / (distance * Math.cos(angle - turn)));
    const light = distance >= 14 ? 0 : level((isSide ? 1 : 0.6) * (1.15 - distance / 13));
    picture.box(column, Math.round((rows - height) / 2), 1, Math.round(height), light);
    for (let row = Math.round((rows + height) / 2); row < rows; row++) {
      const isDark = (row + column) % 2 === 0;
      if (isDark) picture.set(column, row, ((row - rows / 2) / rows) * 0.6);
    }
  }
};

/** A flight through a tunnel with a pattern of tiles. */
export const tunnel: Program = (picture) => (seconds) => {
  const [middleX, middleY] = [picture.columns / 2, picture.rows / 2];
  picture.fill((column, row) => {
    const [x, y] = [
      column + 0.5 - middleX - Math.sin(seconds) * middleX * 0.25,
      row + 0.5 - middleY - Math.cos(seconds * 0.8) * middleY * 0.25,
    ];
    const distance = Math.hypot(x, y) + 0.01;
    const away = (picture.rows * 0.9) / distance + seconds * 2.2;
    const around = (Math.atan2(y, x) / Math.PI) * 4 + seconds * 0.4;
    const isTile = (Math.floor(away) + Math.floor(around)) % 2 === 0;
    return isTile ? level(distance / (picture.rows * 0.5)) : 0;
  });
};

/** Stars that come closer. */
export const stars: Program = (picture, random) => {
  const { columns, rows } = picture;
  const sky = Array.from({ length: Math.round((columns * rows) / 9) }, () => ({
    x: random() * 2 - 1,
    y: random() * 2 - 1,
    away: random(),
  }));
  return (seconds) => {
    picture.clear();
    for (const { x, y, away } of sky) {
      const distance = 1 - ((away + seconds * 0.28) % 1);
      const scale = 0.12 / (distance + 0.02);
      const position = [columns * (0.5 + x * scale), rows * (0.5 + y * scale)] as const;
      picture.set(...position, level(1.15 - distance));
    }
  };
};

/** Drops of liquid that merge. */
export const blobs: Program = (picture) => (seconds) => {
  const { columns, rows } = picture;
  const size = Math.min(columns, rows);
  const drops = [0, 1, 2, 3].map((index) => [
    columns / 2 + Math.sin(seconds * (0.7 + index * 0.23) + index * 2) * columns * 0.32,
    rows / 2 + Math.cos(seconds * (0.9 + index * 0.17) + index) * rows * 0.32,
  ]) as [number, number][];
  picture.fill((x, y) => {
    let field = 0;
    for (const [left, top] of drops) {
      field += (size * size * 0.018) / ((x - left) ** 2 + (y - top) ** 2 + 0.1);
    }
    return field > 1 ? 1 : level(field * field * 0.5);
  });
};
