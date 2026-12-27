//! A display whose lit dots are running VMs. At first, 1,000 VMs start and form the dancer. Then the
//! dancer moves. A dot that stays lit stays the same VM, so a frame needs new VMs only for the dots
//! that were dark before. The rate at which VMs start limits the frames.
//!
//! This is a simulation. It leaves out the removal of the VMs whose dots go dark.

import { BEAT_MS, BEATS, COLUMNS, drawDancer, ROWS } from "./dancer.ts";

/** The time between two images of a screen with 60 Hz. No display changes more often. */
export const TICK_MS = 1000 / 60;

/** The beat at which the dance begins and ends: an arm is up, and the figure has 1,000 dots. */
const OPENING = 18.465;

/** The dots of the first frame in the order in which they appear: from the chest outwards. */
const OPENING_DOTS: readonly number[] = drawDancer(OPENING)
  .flatMap((isLit, index) => (isLit ? [index] : []))
  .sort((a, b) => distanceFromChest(a) - distanceFromChest(b));

/** The number of VMs that the first frame needs. */
export const FLEET = OPENING_DOTS.length;

function distanceFromChest(index: number): number {
  const [x, y] = [index % COLUMNS, Math.floor(index / COLUMNS)];
  return Math.hypot(x - COLUMNS / 2, (y - ROWS * 0.4) * 0.7);
}

/** Returns which dots are lit when a number of VMs has started. */
export function openingFrame(vms: number): boolean[] {
  const running = new Set(OPENING_DOTS.slice(0, Math.floor(vms)));
  return Array.from({ length: COLUMNS * ROWS }, (_, index) => running.has(index));
}

/** A display that starts a number of VMs in each millisecond. */
export class VmDisplay {
  readonly #rate: number;
  #elapsed = 0;
  /** The frame for which VMs are starting, and the number that it needs. */
  #next = openingFrame(FLEET);
  #needed = FLEET;
  /** Whether this frame is the last one. */
  #isLast = false;
  /** The VMs that have been started for the next frame, and those for the frames before it. */
  #ready = 0;
  #inFrames = 0;

  /** Whether each dot is lit. */
  lit: readonly boolean[] = openingFrame(0);
  /** The number of complete frames, and that of the VMs that the display has shown. */
  frames = 0;
  started = 0;

  constructor(vmsPerSecond: number) {
    this.#rate = vmsPerSecond / 1000;
  }

  /** Whether the display shows the last frame of the dance. */
  isOver = false;

  /** Starts the VMs of some milliseconds, and shows the next frame if all of its VMs run. */
  advance(milliseconds: number): void {
    this.#elapsed += milliseconds;
    const starting = milliseconds * this.#rate;
    this.#ready += starting;
    if (this.#ready < this.#needed) {
      // The first frame is the only one that is visible before it is complete.
      if (this.frames === 0) {
        this.lit = openingFrame(this.#ready);
        this.started = Math.floor(this.#ready);
      }
      return;
    }
    this.lit = this.#next;
    this.frames += 1;
    this.#inFrames += this.#needed;
    this.started = this.#inFrames;
    // A display cannot start VMs for a frame that it does not know yet.
    this.#ready = Math.min(this.#ready - this.#needed, starting);
    this.isOver = this.#isLast;
    this.#isLast = this.#elapsed >= BEATS * BEAT_MS;
    this.#next = this.#isLast
      ? openingFrame(FLEET)
      : drawDancer((OPENING + this.#elapsed / BEAT_MS) % BEATS);
    this.#needed = this.#next.filter((isLit, index) => isLit && this.lit[index] !== true).length;
  }
}

/** Returns the frames per second of a whole dance, and its number of VMs. */
export function danceAt(vmsPerSecond: number): { framesPerSecond: number; vms: number } {
  const display = new VmDisplay(vmsPerSecond);
  const ticks = Math.floor((BEATS * BEAT_MS) / TICK_MS);
  for (let tick = 0; tick < ticks; tick++) display.advance(TICK_MS);
  return {
    framesPerSecond: (display.frames * 1000) / (BEATS * BEAT_MS),
    vms: display.started,
  };
}
