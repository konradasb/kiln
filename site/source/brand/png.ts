//! PNG files of polygons. Browsers and phones need the icons in this format, and this small renderer
//! draws them without a browser, so that a test can compare them.

import { crc32, deflateSync, inflateSync } from "node:zlib";
import type { Point } from "./logo.ts";

/** The parts of a row of pixels for which the coverage is computed. */
const SAMPLES = 16;

/** The channels of a pixel: red, green, blue and alpha. */
const CHANNELS = 4;

/** A polygon in pixels, with its colour. The polygons of an image must not overlap. */
export interface Shape {
  colour: string;
  points: readonly Point[];
}

/** Draws a square image. Without a background, it is transparent. */
export function drawPng(size: number, shapes: readonly Shape[], background?: string): Buffer {
  const pixels = new Float64Array(size * size * CHANNELS);
  if (background !== undefined) {
    const colour = channelsOf(background);
    for (let index = 0; index < pixels.length; index++)
      pixels[index] = colour[index % CHANNELS] ?? 0;
  }
  for (const { colour, points } of shapes) blend(pixels, size, coverage(size, points), colour);
  return encode(size, pixels);
}

/** Returns the pixels of an image from `drawPng`, without the compression. */
export function pixelsOf(png: Buffer): Buffer {
  const start = png.indexOf("IDAT");
  const length = png.readUInt32BE(start - 4);
  return inflateSync(png.subarray(start + 4, start + 4 + length));
}

/** Returns the part of each pixel that the polygon covers. */
function coverage(size: number, points: readonly Point[]): Float64Array {
  const covered = new Float64Array(size * size);
  for (let sample = 0; sample < size * SAMPLES; sample++) {
    const row = Math.floor(sample / SAMPLES) * size;
    const crossings = crossingsAt((sample + 0.5) / SAMPLES, points);
    for (let index = 0; index + 1 < crossings.length; index += 2) {
      const from = Math.max(0, crossings[index] ?? 0);
      const to = Math.min(size, crossings[index + 1] ?? 0);
      for (let x = Math.floor(from); x < to; x++) {
        const part = Math.min(to, x + 1) - Math.max(from, x);
        covered[row + x] = (covered[row + x] ?? 0) + part / SAMPLES;
      }
    }
  }
  return covered;
}

/** Returns where a horizontal line crosses the sides of a polygon, from left to right. */
function crossingsAt(y: number, points: readonly Point[]): number[] {
  return points
    .flatMap(([x1, y1], index) => {
      const [x2, y2] = points[(index + 1) % points.length] ?? [x1, y1];
      return y1 <= y !== y2 <= y ? [x1 + ((y - y1) * (x2 - x1)) / (y2 - y1)] : [];
    })
    .sort((left, right) => left - right);
}

/** Lays a colour over the pixels. */
function blend(pixels: Float64Array, size: number, covered: Float64Array, colour: string): void {
  const channels = channelsOf(colour);
  for (let pixel = 0; pixel < size * size; pixel++) {
    const part = covered[pixel] ?? 0;
    if (part === 0) continue;
    const alpha = pixels[pixel * CHANNELS + 3] ?? 0;
    const total = part + alpha * (1 - part);
    for (let channel = 0; channel < 3; channel++) {
      const index = pixel * CHANNELS + channel;
      const below = (pixels[index] ?? 0) * alpha * (1 - part);
      pixels[index] = ((channels[channel] ?? 0) * part + below) / total;
    }
    pixels[pixel * CHANNELS + 3] = total;
  }
}

/** Returns the channels of a colour with six digits. Alpha is 1. */
function channelsOf(colour: string): number[] {
  const value = Number.parseInt(colour.slice(1), 16);
  return [(value >> 16) / 255, ((value >> 8) & 255) / 255, (value & 255) / 255, 1];
}

function encode(size: number, pixels: Float64Array): Buffer {
  const stride = size * CHANNELS;
  // Each row starts with the number of its filter, which is 0.
  const rows = Buffer.alloc((stride + 1) * size);
  for (let index = 0; index < pixels.length; index++) {
    const row = Math.floor(index / stride);
    rows[index + row + 1] = Math.round((pixels[index] ?? 0) * 255);
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  // 8 bits for each channel, and colour type 6: red, green, blue and alpha.
  header.set([8, 6], 8);
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  return Buffer.concat([
    signature,
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(rows, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function chunk(type: string, data: Buffer): Buffer {
  const content = Buffer.concat([Buffer.from(type), data]);
  const [length, checksum] = [Buffer.alloc(4), Buffer.alloc(4)];
  length.writeUInt32BE(data.length);
  checksum.writeUInt32BE(crc32(content));
  return Buffer.concat([length, content, checksum]);
}
