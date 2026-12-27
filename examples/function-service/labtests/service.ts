/**
 * A test of the service with real guests.
 *
 * It needs KVM, and the files that `cargo xtask test` puts on a lab host. Their guest has no Python,
 * so the function is a shell script.
 */

import assert from "node:assert/strict";
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { type TestContext, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { runService } from "../source/service.ts";

const LAB = process.env.KILN_LAB_DIRECTORY ?? "/var/lib/kiln-lab";
const IS_AARCH64 = process.arch === "arm64";
const IDLE_MS = 2000;

/** The init process of this guest does not start the agent, and it has no links for two programs. */
const START_AGENT =
  "busybox mount -t devtmpfs none /dev; busybox mount -t proc none /proc; " +
  "busybox mount -t sysfs none /sys; busybox mount -t tmpfs none /tmp; ip link set lo up; " +
  "for name in nc setsid; do busybox ln -s busybox /bin/$name; done; exec kiln-agent";

const START = `#!/bin/sh
exec nc -lk -p 8080 -e /srv/function/respond
`;

/** Answers one request with its path and the number of requests that this instance has served. */
const RESPOND = String.raw`#!/bin/sh
read -r method path version || exit
while read -r line && [ "$line" != "$(printf '\r')" ]; do :; done
[ "$path" = /hang ] && sleep 60
echo "$path" >>/srv/function/requests
body="$path $(wc -l </srv/function/requests)"
printf 'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n%s' "$body"
`;

/** Returns the number of VMs of the service. */
async function countVms(): Promise<number> {
  const processes = (await readdir("/proc")).filter((name) => /^\d+$/.test(name));
  const commands = await Promise.all(
    processes.map((id) => readFile(`/proc/${id}/cmdline`, "utf8").catch(() => "")),
  );
  return commands.filter((command) => /serve\0.*\/function-service-/.test(command)).length;
}

async function writeFunctions(t: TestContext): Promise<string> {
  const functions = await mkdtemp(join(tmpdir(), "functions-"));
  t.after(() => rm(functions, { recursive: true }));
  for (const name of ["first", "second"]) {
    await mkdir(join(functions, name));
    await writeFile(join(functions, name, "start"), START, { mode: 0o755 });
    await writeFile(join(functions, name, "respond"), RESPOND, { mode: 0o755 });
  }
  return functions;
}

test("clones of a snapshot serve requests on demand", async (t) => {
  const interruption = new AbortController();
  t.after(() => interruption.abort());
  const { promise: listening, resolve } = Promise.withResolvers<AddressInfo>();
  const service = runService(
    {
      machine: {
        command: [join(LAB, "programs/kiln")],
        kernel: join(LAB, IS_AARCH64 ? "guest/Image-aarch64" : "guest/vmlinux-x86_64"),
        image: join(LAB, `guest/rootfs-${IS_AARCH64 ? "aarch64" : "x86_64"}.ext4`),
        kernelArguments: `rw init=/bin/sh -- -c "${START_AGENT}"`,
        memory: "128MiB",
      },
      limits: { maxInstances: 2, idleMs: IDLE_MS },
      functions: await writeFunctions(t),
      address: "127.0.0.1",
      port: 0,
      requestLimitMs: 5000,
    },
    interruption.signal,
    resolve,
  );
  const { port } = await Promise.race([listening, service.then(() => assert.fail("it ended"))]);
  const get = async (path: string) => {
    const response = await fetch(`http://127.0.0.1:${port}${path}`);
    return `${response.status} ${await response.text()}`;
  };

  // The deployment leaves no VM behind.
  assert.equal(await countVms(), 0);
  const start = performance.now();
  assert.equal(await get("/first/a"), "200 /a 1");
  t.diagnostic(`first request: ${(performance.now() - start).toFixed(1)} ms`);
  const next = performance.now();
  assert.equal(await get("/first/b"), "200 /b 2");
  t.diagnostic(`second request: ${(performance.now() - next).toFixed(1)} ms`);
  assert.equal(await get("/second/a"), "200 /a 1");
  assert.equal(await countVms(), 2);

  // The first function needs a new instance, which continues from the snapshot, once the idle one
  // serves another request.
  const responses = await Promise.all([get("/first/c"), get("/first/d")]);
  assert.deepEqual(responses.map((response) => response.slice(-1)).sort(), ["1", "3"]);

  const deadline = performance.now() + 5 * IDLE_MS;
  while ((await countVms()) > 0 && performance.now() < deadline) {
    await sleep(50);
  }
  assert.equal(await countVms(), 0);
  assert.equal(await get("/first/e"), "200 /e 1");
  assert.match(await get("/first/hang"), /^504 /);
  assert.equal(await get("/first/f"), "200 /f 1");

  interruption.abort();
  await service;
  assert.equal(await countVms(), 0);
});
