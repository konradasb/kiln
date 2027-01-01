import assert from "node:assert/strict";
import type { IncomingMessage } from "node:http";
import { join } from "node:path";
import { Readable } from "node:stream";
import { describe, test } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";

import { readBody } from "../src/connection.js";
import { ConnectionLostError } from "../src/index.js";
import { collectBytes } from "../src/received-bytes.js";
import { storeSnapshot } from "../src/snapshot-stream.js";
import { newDirectory } from "./fakes.js";

/** The number of small pieces in a test. */
const COUNT = 200_000;

/** Less than the memory for COUNT objects. */
const MAX_GROWTH = 4 << 20;

setFlagsFromString("--expose-gc");
const collectGarbage: () => void = runInNewContext("gc");

/** Returns the memory of all objects and buffers that are still in use. */
function usedMemory(): number {
  collectGarbage();
  const { heapUsed, arrayBuffers } = process.memoryUsage();
  return heapUsed + arrayBuffers;
}

/** Small pieces, and the memory that they need before the last one. */
class SmallPieces {
  #growth: number | undefined;

  async *from(pieceAt: (index: number) => string): AsyncGenerator<Buffer> {
    const before = usedMemory();
    for (let index = 0; index < COUNT; index += 1) {
      yield Buffer.from(pieceAt(index));
    }
    this.#growth = usedMemory() - before;
  }

  check(): void {
    assert(this.#growth !== undefined);
    assert(this.#growth < MAX_GROWTH, `the pieces need ${this.#growth} bytes`);
  }
}

describe("Received bytes", () => {
  test("pieces of any size become one buffer", async () => {
    const content = Buffer.from(Array.from({ length: 300_000 }, (_, index) => index % 251));
    for (const size of [1, 1000, 70_000, 300_000]) {
      const starts = Array.from({ length: Math.ceil(content.length / size) }, (_, i) => i * size);
      const pieces = Readable.from(starts.map((start) => content.subarray(start, start + size)));
      assert(content.equals(await collectBytes(pieces)));
    }
    assert.equal((await collectBytes(Readable.from([]))).length, 0);
  });

  test("small pieces of a response need little memory", async () => {
    const pieces = new SmallPieces();
    // The function only iterates over the response.
    const response = pieces.from(() => "a") as unknown as IncomingMessage;
    assert.equal(await readBody(response), "a".repeat(COUNT));
    pieces.check();
  });

  test("small pieces of a snapshot need little memory", async (t) => {
    const directory = join(await newDirectory(t), "snapshot");
    const head = `{"kiln_snapshot_stream":1}\n{"file":{"name":"state","bytes":${2 * COUNT}}}\n`;
    const pieces = new SmallPieces();
    const stream = pieces.from((index) => {
      const record = `{"data":{"position":${index},"bytes":1}}\na`;
      return index === 0 ? head + record : record;
    });
    // The stream ends within the state.
    await assert.rejects(storeSnapshot(stream, directory), ConnectionLostError);
    pieces.check();
  });
});
