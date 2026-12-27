import assert from "node:assert/strict";
import { test } from "node:test";
import {
  BEAT_MS,
  BEATS,
  COLUMNS,
  drawDancer,
  ROWS,
  SMALLEST_PART,
} from "../source/browser/dancer.ts";
import { danceAt, FLEET, openingFrame, TICK_MS, VmDisplay } from "../source/browser/vm-display.ts";
import { startTimes } from "../source/figures/fork-bands.ts";
import { runningAtFirstFinish } from "../source/figures/vm-wall.ts";

/** The steps of the tests through the dance, in beats. */
const FRAMES = Array.from({ length: BEATS * 20 }, (_, index) => drawDancer(index / 20));

/** Returns the size of each connected part of a figure, the largest one first. */
function parts(figure: readonly boolean[]): number[] {
  const left = new Set(figure.flatMap((isLit, index) => (isLit ? [index] : [])));
  const sizes: number[] = [];
  for (const first of left) {
    const open = [first];
    let size = 0;
    for (let index = open.pop(); index !== undefined; index = open.pop()) {
      if (!left.delete(index)) continue;
      size += 1;
      for (const row of [-COLUMNS, 0, COLUMNS])
        open.push(index + row - 1, index + row, index + row + 1);
    }
    sizes.push(size);
  }
  return sizes.sort((a, b) => b - a);
}

test("The dancer stays on the display, and no part of the figure is loose", () => {
  for (const [index, figure] of FRAMES.entries()) {
    const at = `at beat ${index / 20}`;
    assert.equal(figure.length, COLUMNS * ROWS);
    const isAtEdge = figure.some(
      (isLit, dot) =>
        isLit && (dot < COLUMNS || dot % COLUMNS === 0 || dot % COLUMNS === COLUMNS - 1),
    );
    assert.ok(!isAtEdge, `the figure is cut off ${at}`);
    assert.ok(figure.slice(-4 * COLUMNS).some(Boolean), `no foot is on the floor ${at}`);
    assert.ok((parts(figure).at(-1) ?? 0) >= SMALLEST_PART, `the figure has loose dots ${at}`);
  }
});

test("The first frame has 1,000 VMs, which start from the chest outwards", () => {
  assert.equal(FLEET, 1000);
  const [early, late] = [openingFrame(118), openingFrame(353)];
  assert.equal(early.filter(Boolean).length, 118);
  assert.ok(early.every((isLit, index) => !isLit || late[index]));
});

test("A display shows complete frames, and needs VMs only for new dots", () => {
  const display = new VmDisplay(1000);
  while (display.frames === 0) display.advance(TICK_MS);
  assert.deepEqual(display.lit, openingFrame(FLEET));
  assert.equal(display.started, FLEET);
  const { lit } = display;
  while (display.frames === 1) {
    assert.equal(display.lit, lit);
    display.advance(TICK_MS);
  }
  const added = display.lit.filter((isLit, index) => isLit && !lit[index]).length;
  assert.equal(display.started - FLEET, added);
});

test("Every display ends in the pose in which the dance began", () => {
  for (const rate of [487, 4133]) {
    const display = new VmDisplay(rate);
    while (!display.isOver) display.advance(TICK_MS);
    assert.deepEqual(display.lit, openingFrame(FLEET));
  }
});

test("The wall shows the VMs that run when the first VMM has started all of them", () => {
  const start = (vmm: "kiln" | "firecracker", rate: number) => ({
    vmm,
    rate,
    time: "",
    memory: "",
  });
  const starts = [start("kiln", 4000), start("firecracker", 1000)];
  assert.equal(runningAtFirstFinish(starts, 4000), FLEET);
  assert.equal(runningAtFirstFinish(starts, 1000), FLEET / 4);
});

test("A display never starts more VMs than its rate allows", () => {
  for (const rate of [500, 4000]) {
    assert.ok(danceAt(rate).vms <= (rate * BEATS * BEAT_MS) / 1000);
  }
  assert.ok(danceAt(4000).framesPerSecond > danceAt(500).framesPerSecond);
});

test("The dance ends as it begins", () => {
  assert.deepEqual(drawDancer(BEATS), drawDancer(0));
});

test("The first and the last clone appear at their measured times", () => {
  const times = startTimes({ before: "", after: "", first: 3.2, last: 23.3 }, 10);
  assert.equal(times.length, 10);
  assert.equal(times[0], 3.2);
  assert.ok(Math.abs((times[9] ?? 0) - 23.3) < 1e-9);
  assert.deepEqual(
    times,
    times.toSorted((a, b) => a - b),
  );
});
