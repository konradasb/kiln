import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { text } from "node:stream/consumers";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import type { NewNetwork } from "../src/documents.js";
import { Client, InvalidResponseError } from "../src/index.js";
import { descriptorCount, openRelay } from "../src/relay.js";
import { newDirectory } from "./fakes.js";

/** Stops this process for a while, like a scheduler with too much other work. */
function stall(ms: number): void {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

test("a response survives a write to a relay that has ended", async () => {
  const program = ["/bin/sh", "-c", "echo []; read request; echo response"];
  const relay = await openRelay("/unused", program, [{ descriptor: 0 }]);
  relay.stream.write("request\n");
  stall(300);
  // Node.js ends each request with an empty write.
  relay.stream.write("");
  assert.equal((await relay.stream.toArray()).join(""), "response\n");
  assert.equal(await relay.end(), undefined);
});

test("the name of a tap device can contain a comma", async () => {
  const program = ["/bin/sh", "-c", 'echo []; read request; echo "$5" "$7" "$9"', "sh"];
  const files = [
    { tap: "tap0", queues: 1 },
    { tap: "a,queues=4", queues: 1 },
    { tap: "a,queues=4", queues: 2 },
  ];
  const relay = await openRelay("/unused", program, files);
  relay.stream.write("request\n");
  const expected = "tap=tap0 tap=a,queues=4,queues=1 tap=a,queues=4,queues=2\n";
  assert.equal((await relay.stream.toArray()).join(""), expected);
  assert.equal(await relay.end(), undefined);
});

test("a socket can begin with a hyphen", async () => {
  const program = ["/bin/sh", "-c", 'echo []; echo "$@"', "sh"];
  const relay = await openRelay("-web.sock", program, []);
  assert.equal(
    (await relay.stream.toArray()).join(""),
    "relay --socket=-web.sock --report-ready\n",
  );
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

test("a relay that is aborted before it is ready receives no request", async () => {
  const waiting = ["/bin/sh", "-c", "exec sleep 60"];
  const signal = AbortSignal.timeout(50);
  const relay = openRelay("/unused", waiting, [{ descriptor: 0 }], signal);
  await assert.rejects(relay, { name: "TimeoutError" });
});

test("a program without the option for the ready line is too old", async () => {
  const message = "error: unexpected argument '--report-ready' found";
  const program = ["/bin/sh", "-c", `echo "${message}" >&2; exit 2`];
  const expected = /must have the version of this package or a later one: unexpected argument/;
  await assert.rejects(openRelay("/unused", program, [{ descriptor: 0 }]), expected);
});

test("a relay with an invalid description of its networks is stopped", async (t) => {
  const processFile = join(await newDirectory(t), "process");
  const files = [{ network: { backend: "automatic" }, onCreated: () => {} }] as const;
  for (const line of ["no JSON", "{}", "[]", "[null]"]) {
    const program = ["/bin/sh", "-c", `echo $$ >'${processFile}'; echo '${line}'; exec sleep 30`];
    await assert.rejects(openRelay("/unused", program, files), InvalidResponseError, line);
    assert.equal(isAlive(Number(await readFile(processFile, "utf8"))), false);
  }
});

test("a relay whose first line never ends is stopped", async () => {
  const program = ["/bin/sh", "-c", "exec cat /dev/zero"];
  await assert.rejects(openRelay("/unused", program, []), InvalidResponseError);
});

test("a relay ends with a response that never ends", async (t) => {
  const directory = await newDirectory(t);
  const processFile = join(directory, "process");
  const answer = "HTTP/1.1 200 X\\r\\nContent-Length: 5\\r\\n\\r\\n";
  const script = `echo $$ >'${processFile}'; echo []; read request; printf '${answer}'; exec sleep 30`;
  const client = new Client("/unused", { timeoutMs: 1000, command: ["/bin/sh", "-c", script] });
  const dump = client.createDump("web", join(directory, "dump"));
  await assert.rejects(dump, { name: "TimeoutError" });
  const relay = Number(await readFile(processFile, "utf8"));
  const deadline = performance.now() + 5000;
  while (isAlive(relay)) {
    assert(performance.now() < deadline, "the relay still runs");
    await sleep(10);
  }
});

function isAlive(id: number): boolean {
  try {
    return process.kill(id, 0);
  } catch {
    return false;
  }
}

/**
 * Evaluates a script with `openRelay`, and returns its output. The process has a group of its own,
 * because an error in the script could kill the whole group.
 */
async function evaluate(script: string, descriptorLimit = 200): Promise<string> {
  const module = new URL("../src/relay.js", import.meta.url);
  const child = spawn(
    "/bin/sh",
    [
      ...["-c", `ulimit -n ${descriptorLimit}; exec "$0" --input-type=module --eval "$1"`],
      ...[process.execPath, `import { openRelay } from "${module}";${script}`],
    ],
    { detached: true, stdio: ["ignore", "pipe", "inherit"] },
  );
  return text(child.stdout);
}

test("a relay that cannot start for lack of descriptors is an error", async () => {
  const output = await evaluate(
    `
    import { openSync, writeSync } from "node:fs";
    try {
      while (true) openSync("/dev/null");
    } catch {}
    const error = await openRelay("/unused", ["/bin/cat"], [{ descriptor: 0 }]).catch((e) => e);
    // A stream would need another descriptor.
    writeSync(1, String(error));
    `,
    100,
  );
  assert.match(output, /^KilnError: cannot start \/bin\/cat: .*EMFILE/);
});

test("an abort without a relay kills nothing else", async () => {
  const output = await evaluate(`
    const files = [{ network: { backend: "automatic" }, onCreated: () => {} }];
    const signal = AbortSignal.abort("enough");
    console.log(await openRelay("/unused", ["/nothing"], files, signal).catch((e) => e));
  `);
  assert.equal(output, "enough\n");
});
