//! The host on the first screen: the places of its VMs, and the programs of its guests.

import assert from "node:assert/strict";
import { test } from "node:test";
import { Picture, seeded } from "../source/browser/guest-picture.ts";
import {
  HOST_VMS,
  memoryOf,
  PHONE_COLUMNS,
  WALL_COLUMNS,
  WALL_ROWS,
} from "../source/browser/host-vms.ts";
import { drawVmHost } from "../source/figures/vm-host.ts";

test("The VMs fill the wall, and do not overlap", () => {
  const units = HOST_VMS.flatMap(({ place: [column, row, width, height] }) =>
    Array.from({ length: width * height }, (_, index) => {
      const [x, y] = [column + (index % width), row + Math.floor(index / width)];
      assert.ok(x <= WALL_COLUMNS && y <= WALL_ROWS);
      return `${x} ${y}`;
    }),
  );
  assert.equal(units.length, WALL_COLUMNS * WALL_ROWS);
  assert.equal(new Set(units).size, units.length);
});

test("The VMs of a phone fill complete rows", () => {
  const areas = HOST_VMS.filter(({ isOnPhone }) => isOnPhone).map(
    ({ place: [, , width, height] }) => width * height,
  );
  assert.equal(areas.reduce((sum, area) => sum + area) % PHONE_COLUMNS, 0);
});

test("Each VM has a name of its own, and the memory of its area", () => {
  assert.equal(new Set(HOST_VMS.map(({ name }) => name)).size, HOST_VMS.length);
  const [largest] = HOST_VMS;
  assert.ok(largest);
  assert.equal(memoryOf(largest), "4 GiB");
  assert.match(drawVmHost().text, /<b>pong<\/b> <span>512 MiB<\/span>/);
});

test("Every program draws a valid picture that changes, at every size", () => {
  for (const { name, program } of HOST_VMS) {
    for (const [columns, rows] of [
      [28, 24],
      [57, 50],
      [6, 5],
    ] as const) {
      const run = () => {
        const picture = new Picture(columns, rows);
        const draw = program(picture, seeded(7));
        const pictures = new Set<string>();
        for (let time = 0; time < 6; time += 1 / 15) {
          draw(time);
          const isValid = picture.levels.every((level) => level >= 0 && level <= 1);
          assert.ok(isValid, `${name} at ${time} s`);
          pictures.add(picture.levels.join());
        }
        return [...pictures];
      };
      const pictures = run();
      if (columns > 6) assert.ok(pictures.length > 10, `${name} stands still`);
      // A restored guest continues as it did the first time.
      assert.deepEqual(run(), pictures, name);
    }
  }
});
