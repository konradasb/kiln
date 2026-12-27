import assert from "node:assert/strict";
import { test } from "node:test";

import type { NewNetwork } from "../src/documents.js";
import { descriptorCount, openRelay } from "../src/relay.js";

/** Stops this process for a while, like a scheduler with too much other work. */
function stall(ms: number): void {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

test("a response survives a write to a relay that has ended", async () => {
  const program = ["/bin/sh", "-c", "read request; echo response"];
  const relay = await openRelay("/unused", program, [{ descriptor: 0 }]);
  relay.stream.write("request\n");
  stall(300);
  // Node.js ends each request with an empty write.
  relay.stream.write("");
  assert.equal((await relay.stream.toArray()).join(""), "response\n");
  assert.equal(await relay.end(), undefined);
});

test("new networks are described before the response", async () => {
  const line = '[{"device":{"fd":0},"mtu":1500},{"device":{"fd":3},"mtu":9000}]';
  const program = [
    "/bin/sh",
    "-c",
    `echo '${line}'; read request; echo "$request" "$5" "$7"`,
    "sh",
  ];
  const mtus: number[] = [];
  const onCreated = ({ mtu }: NewNetwork) => mtus.push(mtu);
  const files = [
    { network: { backend: "automatic", queues: 2 }, onCreated },
    { network: { backend: "user" }, onCreated },
  ] as const;
  assert.equal(descriptorCount(files), 4);
  const relay = await openRelay("/unused", program, files);
  assert.deepEqual(mtus, [1500, 9000]);
  relay.stream.write("request\n");
  const passed = files.map(({ network }) => `network=${JSON.stringify(network)}`);
  const expected = `request ${passed.join(" ")}\n`;
  assert.equal((await relay.stream.toArray()).join(""), expected);
  assert.equal(await relay.end(), undefined);
});

test("a network that cannot be created is an error", async () => {
  const files = [{ network: { backend: "automatic" }, onCreated: () => {} }] as const;
  const failing = ["/bin/sh", "-c", "echo 'error: no permission' >&2; exit 1"];
  await assert.rejects(openRelay("/unused", failing, files), /^KilnError: no permission$/);
  await assert.rejects(openRelay("/unused", ["/nothing"], files), /cannot start \/nothing/);
  const reason = new Error("enough");
  const controller = new AbortController();
  setTimeout(() => controller.abort(reason), 20);
  const endless = ["/bin/sh", "-c", "exec sleep 60"];
  await assert.rejects(openRelay("/unused", endless, files, controller.signal), reason);
});
