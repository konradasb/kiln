import assert from "node:assert/strict";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";

import { pause, withTimeLimit } from "../src/time-limit.js";

/** Returns the function that runs the garbage collector. */
function garbageCollector(): () => void {
  setFlagsFromString("--expose-gc");
  return runInNewContext("gc");
}

test("a time limit survives the garbage collector", async () => {
  const collect = garbageCollector();
  const caller = new AbortController();
  const reasons: unknown[] = [];
  // Only the listener refers to the signal, like that of a request in progress.
  const start = () => {
    const signal = withTimeLimit(caller.signal, 200);
    signal.addEventListener("abort", () => reasons.push(signal.reason.name));
  };
  start();
  for (let count = 0; count < 5; count++) {
    await sleep(10);
    collect();
  }
  await sleep(500);
  assert.deepEqual(reasons, ["TimeoutError"]);
});

test("the caller can end an operation before its time limit", () => {
  const caller = new AbortController();
  const signal = withTimeLimit(caller.signal, 60_000);
  caller.abort(new Error("stopped"));
  assert.equal(signal.reason.message, "stopped");
});

test("a pause ends with the reason of the signal", async () => {
  const reason = new Error("enough");
  const caller = new AbortController();
  const paused = pause(10_000, caller.signal);
  caller.abort(reason);
  await assert.rejects(paused, reason);
});
