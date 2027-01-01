import assert from "node:assert/strict";
import { once } from "node:events";
import { symlink, unlink } from "node:fs/promises";
import { join } from "node:path";
import { describe, type TestContext, test } from "node:test";

import {
  AccessDeniedError,
  Client,
  ErrorCode,
  type Event,
  InvalidResponseError,
  ProblemError,
} from "../src/index.js";
import {
  type Answer,
  answering,
  collect,
  event,
  fakeKiln,
  NOT_FOUND,
  newDirectory,
  serve,
} from "./fakes.js";

const HEAD = "HTTP/1.1 200 X\r\n\r\n";

/** The response of a server that already has the maximum number of event streams. */
const FULL: Answer = [503, { ...NOT_FOUND, code: "KILN-E0104", status: 503 }];

/** Returns a client of a process that gives each answer once. Then the VM no longer exists. */
function answerInOrder(t: TestContext, ...answers: Answer[]) {
  return fakeKiln(t, () => answers.shift() ?? [404, NOT_FOUND]);
}

/** Returns the IDs of all events. */
async function idsOf(events: AsyncIterable<Event>): Promise<number[]> {
  return (await collect(events)).map(({ id }) => id);
}

function isFull(error: unknown): boolean {
  return error instanceof ProblemError && error.code === ErrorCode.HostExhausted;
}

describe("Event streams", () => {
  test("events have their properties", async (t) => {
    const lines = [
      ": hello\n\nid: 5\n",
      event(5, "new-kind"),
      event(6, "snapshot-progress", { snapshot: "a1", written: "1GiB", size: "4GiB" }),
      event(7, "stopped", { stop: { reason: "crashed" } }),
    ];
    const answer = `HTTP/1.1 200 X\r\n\r\n${lines.join("")}`;
    const { client, requests } = await answerInOrder(t, answer);
    const [first, progress, last] = await collect(client.events("web", { after: 4 }));
    assert.equal(first?.type as string, "new-kind");
    assert(progress?.type === "snapshot-progress" && last?.type === "stopped");
    assert.deepEqual([progress.snapshot, progress.written], ["a1", "1GiB"]);
    assert.deepEqual(last.stop, { reason: "crashed" });
    assert.equal(requests[0]?.headers["Last-Event-ID"], "4");
  });

  test("events are checked like other documents", async (t) => {
    for (const line of [event(1, "stopped"), `data:${"x".repeat((1 << 20) + 1)}`]) {
      const { client } = await fakeKiln(t, () => `HTTP/1.1 200 X\r\n\r\n${line}`);
      await assert.rejects(collect<Event>(client.events("web")), InvalidResponseError);
    }
  });

  test("a signal ends the wait for events", async (t) => {
    const socket = await serve(t, async (connection) => {
      await once(connection, "data");
      connection.write(`HTTP/1.1 200 X\r\n\r\n${event(1, "started")}`);
    });
    const signal = AbortSignal.timeout(100);
    const types: string[] = [];
    await assert.rejects(
      async () => {
        for await (const { type } of new Client(socket).events("web", { signal })) {
          types.push(type);
        }
      },
      { name: "TimeoutError" },
    );
    assert.deepEqual(types, ["started"]);
  });

  test("events continue after the last one on another connection", async (t) => {
    const { client, requests } = await answerInOrder(
      t,
      HEAD + event(5, "started"),
      FULL,
      // The response of a gateway without a connection to the VM.
      [502, "a page"],
      "",
      `${HEAD}${event(6, "paused")}data: {"id":7,"ty`,
      "HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n100\r\n: hello\n",
      HEAD + event(7, "resumed"),
    );
    assert.deepEqual(await idsOf(client.events("web")), [5, 6, 7]);
    const after = requests.map(({ headers }) => headers["Last-Event-ID"]);
    assert.deepEqual(after, [undefined, "5", "5", "5", "5", "6", "6", "7"]);
  });

  test("events end with the process", async (t) => {
    const path = join(await newDirectory(t), "ending");
    const handle = answering(() => HEAD + event(1, "started"), []);
    const socket = await serve(t, async (connection) => {
      // The link disappears like the socket of a process.
      await unlink(path);
      await handle(connection);
    });
    await symlink(socket, path);
    assert.deepEqual(await idsOf(new Client(path).events("web")), [1]);
  });

  test("a full server is asked again for a limited time", async (t) => {
    const { client } = await answerInOrder(t, FULL, HEAD + event(1, "started"));
    assert.deepEqual(await idsOf(client.events("web")), [1]);

    const full = await answerInOrder(t, ...Array<Answer>(5).fill(FULL));
    await assert.rejects(idsOf(full.client.events("web")), isFull);
    assert.equal(full.requests.length, 5);

    const signal = AbortSignal.timeout(50);
    const slow = await answerInOrder(t, FULL);
    await assert.rejects(idsOf(slow.client.events("web", { signal })), { name: "TimeoutError" });

    // Another request with this code may have had an effect.
    const other = await answerInOrder(t, FULL);
    await assert.rejects(other.client.start("web"), isFull);
    assert.equal(other.requests.length, 1);
  });

  test("a lasting failure ends the events", async (t) => {
    const first = HEAD + event(1, "started");
    const full = await answerInOrder(t, first, ...Array<Answer>(5).fill(FULL));
    await assert.rejects(idsOf(full.client.events("web")), isFull);
    const denied = await answerInOrder(t, first, [401, ""]);
    await assert.rejects(idsOf(denied.client.events("web")), AccessDeniedError);
    assert.equal(denied.requests.length, 2);
  });
});
