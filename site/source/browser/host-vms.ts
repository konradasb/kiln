//! The VMs of the host on the first screen: their programs, and their places on the wall.

import { ant, fire, life, mandelbrot, ripples, rule30 } from "./guest-automata.ts";
import type { Program } from "./guest-picture.ts";
import { blobs, cube, donut, globe, maze, stars, terrain, tunnel } from "./guest-scenes.ts";
import { clock, htop, pong, rain, scope, screensaver, snake, sort, tail } from "./guest-tools.ts";

/** A VM of the host. */
export interface HostVm {
  /** The name of its program. */
  name: string;
  program: Program;
  /** The first column and row on the wall, and the size of the tile. All of them count units. */
  place: readonly [column: number, row: number, width: number, height: number];
  /** Whether a phone also shows this VM. */
  isOnPhone: boolean;
}

/** The size of the wall in units. */
export const [WALL_COLUMNS, WALL_ROWS] = [12, 5];

/** The width of the wall of a phone in units. */
export const PHONE_COLUMNS = 4;

/** The memory of a guest for each unit of its tile. */
export const UNIT_MEBIBYTES = 256;

function vm(name: string, program: Program, place: HostVm["place"], isOnPhone = false): HostVm {
  return { name, program, place, isOnPhone };
}

/** The VMs, the largest one first. They are in the order in which a phone shows them. */
export const HOST_VMS: readonly HostVm[] = [
  vm("donut.c", donut, [5, 1, 4, 4], true),
  vm("doom-fire", fire, [1, 1, 2, 2], true),
  vm("life", life, [3, 3, 2, 2], true),
  vm("pong", pong, [3, 1, 2, 1], true),
  vm("snake", snake, [1, 5, 1, 1], true),
  vm("globe", globe, [2, 3, 1, 1], true),
  vm("cube", cube, [3, 2, 1, 1], true),
  vm("htop", htop, [4, 2, 1, 1], true),
  vm("sort", sort, [1, 4, 2, 1], true),
  vm("sunset", terrain, [9, 1, 4, 2]),
  vm("maze", maze, [11, 3, 2, 2]),
  vm("rule30", rule30, [1, 3, 1, 1]),
  vm("tunnel", tunnel, [2, 5, 1, 1]),
  vm("scope", scope, [3, 5, 2, 1]),
  vm("rain", rain, [5, 5, 1, 1]),
  vm("stars", stars, [6, 5, 2, 1]),
  vm("tail -f", tail, [8, 5, 1, 1]),
  vm("blobs", blobs, [9, 3, 1, 1]),
  vm("ant", ant, [10, 3, 1, 1]),
  vm("mandelbrot", mandelbrot, [9, 4, 2, 1]),
  vm("screensaver", screensaver, [9, 5, 2, 1]),
  vm("ripples", ripples, [11, 5, 1, 1]),
  vm("clock", clock, [12, 5, 1, 1]),
];

/** Returns the memory of a VM for people. */
export function memoryOf({ place: [, , width, height] }: HostVm): string {
  const mebibytes = width * height * UNIT_MEBIBYTES;
  return mebibytes < 1024 ? `${mebibytes} MiB` : `${mebibytes / 1024} GiB`;
}
