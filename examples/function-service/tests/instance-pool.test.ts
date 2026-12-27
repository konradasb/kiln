import assert from "node:assert/strict";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { BusyError, InstancePool } from "../source/instance-pool.ts";

/** A pool of instances that only remember whether they exist. */
function fakePool({ maxInstances = 2, idleMs = 60_000 } = {}) {
  const started: string[] = [];
  const ended: string[] = [];
  const errors: unknown[] = [];
  const start = async (functionName: string) => {
    if (functionName === "broken") {
      throw new Error("no snapshot");
    }
    const name = `${functionName}-${started.length}`;
    started.push(name);
    return {
      name,
      end: async () => {
        ended.push(name);
      },
    };
  };
  const pool = new InstancePool(start, { maxInstances, idleMs }, (error) => errors.push(error));
  return { pool, started, ended, errors };
}

/** A request that lasts until `finish` is called. */
function openRequest() {
  const { promise, resolve } = Promise.withResolvers<void>();
  return { action: () => promise, finish: resolve };
}

test("an idle instance serves the next request", async () => {
  const { pool, started, ended } = fakePool();
  assert.equal(await pool.use("a", async ({ name }) => name), "a-0");
  assert.equal(await pool.use("a", async ({ name }) => name), "a-0");
  assert.deepEqual([started, ended], [["a-0"], []]);
  await pool.close();
  assert.deepEqual(ended, ["a-0"]);
});

test("an instance serves one request at a time", async () => {
  const { pool, started } = fakePool();
  const first = openRequest();
  const running = pool.use("a", first.action);
  await pool.use("a", async () => {});
  assert.deepEqual(started, ["a-0", "a-1"]);
  first.finish();
  await running;
  await pool.close();
});

test("the number of instances is limited", async () => {
  const { pool, ended } = fakePool({ maxInstances: 1 });
  const first = openRequest();
  const running = pool.use("a", first.action);
  await assert.rejects(
    pool.use("a", async () => {}),
    BusyError,
  );
  first.finish();
  await running;
  // An idle instance of another function makes room.
  assert.equal(await pool.use("b", async ({ name }) => name), "b-1");
  assert.deepEqual(ended, ["a-0"]);
  await pool.close();
});

test("an instance is ended after an error", async () => {
  const { pool, ended } = fakePool({ maxInstances: 1 });
  const failure = new Error("the guest crashed");
  await assert.rejects(
    pool.use("a", () => Promise.reject(failure)),
    failure,
  );
  assert.deepEqual(ended, ["a-0"]);
  // A failed start does not use up the limit.
  await assert.rejects(pool.use("broken", async () => {}));
  assert.equal(await pool.use("a", async ({ name }) => name), "a-1");
  await pool.close();
});

test("an idle instance is ended after some time", async () => {
  const { pool, ended, errors } = fakePool({ idleMs: 1 });
  await pool.use("a", async () => {});
  while (ended.length === 0) {
    await sleep(1);
  }
  assert.equal(await pool.use("a", async ({ name }) => name), "a-1");
  await pool.close();
  assert.deepEqual([ended, errors], [["a-0", "a-1"], []]);
});
