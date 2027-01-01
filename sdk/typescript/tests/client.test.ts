import assert from "node:assert/strict";
import { type StdioOptions, spawn } from "node:child_process";
import { once } from "node:events";
import { mkdir, open, readFile } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { join } from "node:path";
import type { Readable } from "node:stream";
import { describe, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { connectOnce } from "../src/connection.js";
import {
  Client,
  ConnectionLostError,
  ErrorCode,
  type Event,
  InvalidResponseError,
  type Jail,
  LaunchError,
  launch,
  launchInJail,
  NotConnectedError,
  ProblemError,
  parseSize,
  pathInJail,
  type VmSpec,
} from "../src/index.js";
import { jailArguments } from "../src/jail.js";
import {
  type Answer,
  FAKE_PROGRAM,
  fakeKiln,
  LARGE_SPEC,
  NOT_FOUND,
  newDirectory,
  refuseEarly,
  serve,
  vmDocument,
  withEndlessRelay,
} from "./fakes.js";

function event(id: number, type: string, more: object = {}): string {
  return `data:${JSON.stringify({ id, time: "2026-12-23T01:02:03Z", type, ...more })}\n\n`;
}

async function collect<T>(items: AsyncIterable<T>): Promise<T[]> {
  const collected: T[] = [];
  for await (const item of items) {
    collected.push(item);
  }
  return collected;
}

describe("Client", () => {
  test("requests belong to a trace", async (t) => {
    const span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    const traced = client.withTraceContext(span);
    for (const each of [traced, client, traced.withTraceContext(`${span}\r\nX: y`)]) {
      await each.pause("web");
    }
    const sent = requests.map(({ headers }) => headers.traceparent);
    assert.deepEqual(sent, [span, undefined, undefined]);
  });

  test("run sends the spec and returns the VM", async (t) => {
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const spec: VmSpec = {
      boot: { kernel: "/vmlinux" },
      memory: { size: "128MiB" },
      disks: [{ path: "/root.ext4", read_only: true }],
      vsock: { socket: "/v", host_ports: { 80: "/w" } },
    };
    const vm = await client.run(spec);
    assert.deepEqual([vm.name, vm.state, vm.spec.memory?.size], ["web", "running", "128MiB"]);
    assert.equal(requests[0]?.line, "POST /v1/vms");
    assert.equal(requests[0]?.headers["Content-Type"], "application/json");
    assert.deepEqual(requests[0]?.body, { spec, start: true });
  });

  test("open files are sent in ascending order", async (t) => {
    const directory = await newDirectory(t);
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    const kernel = await open(join(directory, "kernel"), "w+");
    const disk = await open(join(directory, "disk"), "w+");
    t.after(() => Promise.all([kernel.close(), disk.close()]));
    const first = Math.min(kernel.fd, disk.fd);
    const path = `/dev/fd/${disk.fd}`;
    await client.create({ boot: { kernel: `/dev/fd/${kernel.fd}` }, disks: [{ path }, { path }] });
    assert.equal(requests[0]?.body.spec.disks[0].path, path);
    const content = await readFile(join(directory, "disk"), "utf8");
    assert.equal(content, disk.fd === first ? "file 0" : "file 1");
    const server = `/dev/fd/${kernel.fd}`;
    await client.restore("/snapshot", { parents: [path], memoryServer: server });
    // The fake program appends to each file that it receives.
    const other = await readFile(join(directory, "kernel"), "utf8");
    const position = kernel.fd === first ? "file 0" : "file 1";
    assert.equal(other, position + position);
    const layers = [`${server}/base.layer`, "/dev/fd/01/base.layer"];
    await client.restore("/snapshot", { overrides: { disks: { disk0: { layers } } } });
    const last = await readFile(join(directory, "kernel"), "utf8");
    assert.equal(last, `${other}file 0`);
    const files = { "/snapshot/memory": server };
    await client.restore("/snapshot", { files });
    assert.deepEqual(requests.at(-1)?.body.snapshot.files, files);
    assert.equal(await readFile(join(directory, "kernel"), "utf8"), `${last}file 0`);
  });

  test("a failed relay has the error of a direct connection", async (t) => {
    const directory = await newDirectory(t);
    const client = new Client(join(directory, "nothing"), { command: FAKE_PROGRAM });
    const spec = { disks: [{ path: "/dev/fd/0" }] };
    await assert.rejects(client.create(spec), NotConnectedError);
    const without = new Client(join(directory, "nothing"), { command: ["/no/kiln"] });
    await assert.rejects(without.create(spec), /cannot start \/no\/kiln/);
  });

  test("an update changes a running VM", async (t) => {
    const status = { size: "0B", actual_size: "1GiB", guest: { free: "2MiB" }, new: 1 };
    const { client, requests } = await fakeKiln(t, ({ line }) => [
      200,
      line.startsWith("PATCH") ? vmDocument() : status,
    ]);
    const update = { memory: { size: "2GiB" }, networks: { net0: { reach: [] } } };
    assert.equal((await client.update("web", update)).name, "web");
    const { actual_size, guest } = await client.balloon("web");
    assert.deepEqual([actual_size, guest?.free, guest?.total], ["1GiB", "2MiB", undefined]);
    assert.deepEqual(
      requests.map(({ line }) => line),
      ["PATCH /v1/vms/web", "GET /v1/vms/web/balloon"],
    );
    assert.deepEqual(requests[0]?.body, update);
  });

  test("the smaller requests have their paths", async (t) => {
    const { client, requests } = await fakeKiln(t, ({ line }) =>
      line.endsWith("metrics") ? [200, "kiln_vm_vcpus 2\n"] : [200, { size: "412MiB" }],
    );
    assert.equal(await client.metrics(), "kiln_vm_vcpus 2\n");
    assert.equal(await client.reclaimMemory("web"), "412MiB");
    await client.delete("web");
    assert.deepEqual(
      requests.map(({ line }) => line),
      ["GET /v1/metrics", "POST /v1/vms/web/balloon/reclaim", "DELETE /v1/vms/web"],
    );
  });

  test("a problem has its code, and a name or an ID is one path segment", async (t) => {
    const { client, requests } = await fakeKiln(t, () => [404, NOT_FOUND]);
    await assert.rejects(client.stop("../a b?c"), (error) => {
      assert(error instanceof ProblemError);
      assert.equal(error.code, ErrorCode.VmNotFound);
      assert.equal(error.problem.status, 404);
      assert.equal(`${error}`, "ProblemError: There is no VM `web`. (Look.) [KILN-E0302]");
      return true;
    });
    assert.equal(requests[0]?.line, "POST /v1/vms/..%2Fa%20b%3Fc/stop");
    await assert.rejects(client.removeShare("web", "../a b?c"), ProblemError);
    assert.equal(requests[1]?.line, "DELETE /v1/vms/web/shares/..%2Fa%20b%3Fc");
  });

  test("a refusal arrives although the request was not read", async (t) => {
    let attempts = 0;
    const socket = await serve(t, (connection) => {
      attempts += 1;
      refuseEarly(connection);
    });
    // The response and the failed write arrive in any order.
    for (let attempt = 1; attempt <= 300; attempt += 1) {
      await assert.rejects(
        new Client(socket).create(LARGE_SPEC),
        (error) => error instanceof ProblemError && error.code === ErrorCode.RequestTooLarge,
      );
      assert.equal(attempts, attempt);
    }
    // Without a response, Kiln may have handled the request or not.
    const silent = await serve(t, (connection) => {
      connection.once("data", () => connection.destroy());
    });
    await assert.rejects(new Client(silent).create(LARGE_SPEC), ConnectionLostError);
  });

  test("the time limit applies to a request that is not read", async (t) => {
    const client = new Client(await serve(t, () => {}), { timeoutMs: 50 });
    await assert.rejects(client.create(LARGE_SPEC), { name: "TimeoutError" });
  });

  test("failures without a response are distinct", async (t) => {
    await assert.rejects(new Client("/nothing").vms(), NotConnectedError);
    const vm = vmDocument();
    const cases: [Answer, typeof ConnectionLostError | typeof InvalidResponseError][] = [
      ["", ConnectionLostError],
      ["HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{}", ConnectionLostError],
      ["nonsense\r\n\r\n", InvalidResponseError],
      [[200, "<html>"], InvalidResponseError],
      [[200, "[".repeat(100_000)], InvalidResponseError],
      [[200, " ".repeat((16 << 20) + 1)], InvalidResponseError],
      [[200, "null"], InvalidResponseError],
      [[200, { ...vm, name: 5 }], InvalidResponseError],
      [[200, { ...vm, process: { id: 1.5 } }], InvalidResponseError],
      [[200, { ...vm, spec: { disks: {} } }], InvalidResponseError],
      [[200, { ...vm, addresses: { net0: 1 } }], InvalidResponseError],
      [[200, { name: "web" }], InvalidResponseError],
    ];
    for (const [answer, expected] of cases) {
      const { client } = await fakeKiln(t, () => answer);
      await assert.rejects(client.vm("web"), expected, String(answer).slice(0, 60));
    }
  });

  test("an unexpected change of the protocol is an invalid response", async (t) => {
    const left = new Promise<void>((resolve, reject) => {
      const answer = "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: x\r\n\r\n";
      const socket = serve(t, (connection) => {
        connection.once("data", () => connection.write(answer));
        connection.once("close", () => resolve());
      });
      const request = socket.then((path) => new Client(path, { timeoutMs: 5000 }).vm("web"));
      assert.rejects(request, InvalidResponseError).catch(reject);
    });
    await left;
  });

  test("an aborted request with files is not sent", async (t) => {
    const { client, requests } = await fakeKiln(t, () => [200, {}]);
    const reason = new Error("enough");
    const path = join(await newDirectory(t), "dump");
    const signal = AbortSignal.abort(reason);
    await assert.rejects(client.createDump("web", path, { signal }), reason);
    await assert.rejects(readFile(path), { code: "ENOENT" });
    assert.deepEqual(requests, []);
  });

  test("a spec that cannot be sent rejects the promise", async (t) => {
    const { client } = await fakeKiln(t, () => [201, vmDocument()]);
    const spec = { memory: { size: "128MiB" }, disks: 5 } as unknown as VmSpec;
    const directory = 5 as unknown as string;
    for (const call of [
      () => client.create(spec),
      () => client.run(spec),
      () => client.restore(directory),
    ]) {
      let request: Promise<unknown> | undefined;
      assert.doesNotThrow(() => {
        request = call();
        request.catch(() => {});
      });
      await assert.rejects(request as Promise<unknown>);
    }
  });

  test("slow bytes do not extend the timeout", async (t) => {
    const socket = await serve(t, async (connection) => {
      // Node.js 24 rejects a response that precedes the request.
      await once(connection, "data");
      connection.write("HTTP/1.1 200 X\r\nContent-Length: 500\r\n\r\n");
      while (!connection.destroyed) {
        connection.write(" ");
        await sleep(10);
      }
    });
    const started = performance.now();
    const timeout = { name: "TimeoutError" };
    await assert.rejects(new Client(socket, { timeoutMs: 100 }).vms(), timeout);
    const silent = await serve(t, () => {});
    await assert.rejects(new Client(silent, { timeoutMs: 100 }).vms(), timeout);
    const reason = new Error("enough");
    const signal = AbortSignal.abort(reason);
    await assert.rejects(new Client(silent).vms({ signal }), reason);
    assert(performance.now() - started < 2000);
  });

  test("events end with the connection", async (t) => {
    const lines = [
      ": hello\n\nid: 5\n",
      event(5, "new-kind"),
      event(6, "snapshot-progress", { snapshot: "a1", written: "1GiB", size: "4GiB" }),
      event(7, "stopped", { stop: { reason: "crashed" } }),
    ];
    const answer = `HTTP/1.1 200 X\r\n\r\n${lines.join("")}`;
    const { client, requests } = await fakeKiln(t, () => answer);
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

  test("wait returns how the VM ended", async (t) => {
    const stop = { reason: "powered-off" };
    const { client } = await fakeKiln(t, ({ line }) =>
      line.endsWith("/events")
        ? `HTTP/1.1 200 X\r\n\r\n${event(3, "stopped", { stop })}`
        : [200, { ...vmDocument(), state: "stopped", stop }],
    );
    assert.deepEqual(await client.wait("web"), stop);
  });

  test("wait tolerates the end of the process", async (t) => {
    const stop = { reason: "powered-off" };
    const later = { ...vmDocument(), state: "stopped", stop: { reason: "crashed" } };
    for (const [lostCount, reason] of [
      [1, "crashed"],
      [2, "powered-off"],
    ] as const) {
      const answers: Answer[] = [
        `HTTP/1.1 200 X\r\n\r\n${event(3, "stopped", { stop })}`,
        ...Array<Answer>(lostCount).fill(""),
        [200, later],
      ];
      const { client } = await fakeKiln(t, () => answers.shift() ?? "");
      assert.deepEqual(await client.wait("web"), { reason });
    }
  });

  test("the console carries both directions", async (t) => {
    const socket = await serve(t, async (connection) => {
      const next = () => new Promise<Buffer>((resolve) => connection.once("data", resolve));
      assert.match((await next()).toString(), /Upgrade: kiln-console/);
      connection.write(
        "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: kiln-console\r\n\r\nlogin: ",
      );
      connection.end(await next());
    });
    const console = await new Client(socket).console("web");
    console.write("root\n");
    assert.equal(Buffer.concat(await collect<Buffer>(console)).toString(), "login: root\n");

    const { client } = await fakeKiln(t, () => [404, NOT_FOUND]);
    await assert.rejects(client.console("web"), ProblemError);
  });

  test("a migration connects the processes", async (t) => {
    const arrived: string[] = [];
    const destination = await serve(t, async (connection) => {
      const next = () => new Promise<Buffer>((resolve) => connection.once("data", resolve));
      const request = (await next()).toString();
      assert.match(request, /^POST \/v1\/migrations /);
      assert.match(request, /Upgrade: kiln-migration/);
      assert.match(request, /"name":"web-2"/);
      connection.write("HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: kiln-migration\r\n\r\n");
      arrived.push((await next()).toString());
    });
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    const options = { overrides: { name: "web-2" }, maxPauseMs: 50, copyOverlays: ["root"] };
    const vm = await client.migrate("web", new Client(destination), options);
    assert.equal(vm.name, "web");
    assert.equal(requests[1]?.line, "POST /v1/vms/web/migrations");
    assert.deepEqual(requests[1]?.body, {
      connection: { fd: 0 },
      max_pause_ms: 50,
      copy_overlays: ["root"],
    });
    assert.deepEqual(arrived, ["file 0"]);
  });

  test("a migration that is cancelled too late has an outcome", async (t) => {
    const migrate = async (status: number, document?: object) => {
      const destination = await serve(t, (connection) => {
        connection.once("data", () => {
          connection.write(
            "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: kiln-migration\r\n\r\n",
          );
        });
      });
      const cancellation = new AbortController();
      const socket = await serve(t, (connection) => {
        const respond = (code: number, content: object) => {
          const body = JSON.stringify(content);
          connection.end(`HTTP/1.1 ${code} X\r\nContent-Length: ${body.length}\r\n\r\n${body}`);
        };
        connection.once("data", (request) => {
          if (request.includes("/migrations ")) {
            // The response is only sent once the client has ended its direction.
            connection.allowHalfOpen = true;
            connection.once("end", () =>
              document === undefined ? connection.destroy() : respond(status, document),
            );
            cancellation.abort();
          } else {
            respond(200, vmDocument());
          }
        });
      });
      const source = new Client(socket, { command: FAKE_PROGRAM });
      return source.migrate("web", new Client(destination), { signal: cancellation.signal });
    };
    assert.equal((await migrate(200, vmDocument())).name, "web");
    const code = ErrorCode.MigrationOutcomeUnknown;
    await assert.rejects(migrate(409, { ...NOT_FOUND, status: 409, code }), { code });
    const interrupted = { ...NOT_FOUND, status: 409, code: ErrorCode.MigrationInterrupted };
    await assert.rejects(migrate(409, interrupted), { name: "AbortError" });
    await assert.rejects(migrate(0), (error: Error) => {
      assert.ok(error instanceof ProblemError);
      assert.equal(error.code, ErrorCode.MigrationOutcomeUnknown);
      assert.equal((error.cause as Error).name, "AbortError");
      return true;
    });
  });

  test("a migration that is cancelled before its request is not unknown", async (t) => {
    const destination = await serve(t, (connection) => {
      connection.once("data", () => {
        connection.write(
          "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: kiln-migration\r\n\r\n",
        );
      });
    });
    const { client, requests } = await fakeKiln(t, () => [200, vmDocument()]);
    const { client: waiting, untilItStarts } = await withEndlessRelay(t, client);
    const cancellation = new AbortController();
    const { signal } = cancellation;
    const migration = waiting.migrate("web", new Client(destination), { signal });
    untilItStarts().then(() => cancellation.abort());
    await assert.rejects(migration, { name: "AbortError" });
    assert.equal(requests.length, 1);
  });

  test("restore sends the overrides", async (t) => {
    const { client, requests } = await fakeKiln(t, () => [201, vmDocument()]);
    await client.restore("/s");
    assert.equal(requests[0]?.body.start, true);
    const { path, clock, memory } = requests[0]?.body.snapshot ?? {};
    assert.deepEqual([path, clock, memory], ["/s", "catch-up", { load: "lazy" }]);
    const overrides = { name: "web-2", disks: { disk0: { overlay: "/o", layers: [] } } };
    await client.restore("/s", {
      parents: ["/p"],
      load: "eager",
      memoryServer: "/m",
      memoryTimeoutMs: 3000,
      diskServer: { socket: "/d", on_timeout: "stop" },
      clock: "continue",
      paused: true,
      overrides,
    });
    assert.deepEqual(requests[1]?.body, {
      snapshot: {
        path: "/s",
        parents: ["/p"],
        memory: { source: "server", load: "eager", socket: "/m", timeout_ms: 3000 },
        disk_server: { socket: "/d", on_timeout: "stop" },
        clock: "continue",
        overrides,
      },
      start: false,
    });
  });
});

describe("launch", () => {
  test("launch returns once Kiln serves", async (t) => {
    const socket = join(await newDirectory(t), "api.sock");
    await using vmm = await launch(socket, { command: FAKE_PROGRAM, detached: true });
    await assert.rejects(launch(socket), /another process already listens/);
    // A process with a session of its own leads a process group, which a negative ID refers to.
    assert(process.kill(-(vmm.process.pid as number), 0));
    vmm.process.ref();
    const exit = new Promise((resolve) => vmm.process.once("exit", resolve));
    await assert.rejects(vmm.vms(), ConnectionLostError);
    assert.equal(await exit, 3);
  });

  // macOS refuses a connection if the accept queue is full.
  test("launch recognizes a busy process", { skip: process.platform !== "linux" }, async (t) => {
    const socket = join(await newDirectory(t), "api.sock");
    const program = `
      const server = require("node:net").createServer();
      server.listen({ path: process.argv[1], backlog: 1 }, () => {
        require("node:fs").writeSync(1, "ready");
        // The process accepts no connection from now on.
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 60_000);
      });`;
    const stdio: StdioOptions = ["ignore", "pipe", "inherit"];
    const busy = spawn(process.execPath, ["-e", program, socket], { stdio });
    t.after(() => busy.kill("SIGKILL"));
    await once(busy.stdout as Readable, "data");
    const waiting: Socket[] = [];
    t.after(() => {
      for (const connection of waiting) {
        connection.destroy();
      }
    });
    const fill = async () => {
      while (true) {
        waiting.push(await connectOnce(socket));
      }
    };
    await assert.rejects(fill(), { code: "EAGAIN" });
    await assert.rejects(launch(socket), /another process already listens/);
  });

  test("launch waits for the socket of a killed process", async (t) => {
    const socket = join(await newDirectory(t), "api.sock");
    // In contrast to a killed process, this server also removes its socket.
    const server = createServer((connection) => connection.destroy());
    server.listen(socket);
    await once(server, "listening");
    setTimeout(() => server.close(), 100);
    await assert.rejects(launch(socket, { command: [...FAKE_PROGRAM, "fail"] }), /no KVM$/);
  });

  test("one of two concurrent launches fails", async (t) => {
    const socket = join(await newDirectory(t), "api.sock");
    const command = [...FAKE_PROGRAM, "slow"];
    const launches = [launch(socket, { command }), launch(socket, { command })];
    const results = await Promise.allSettled(launches);
    for (const result of results) {
      if (result.status === "fulfilled") {
        await result.value.kill();
      }
    }
    assert.deepEqual(results.map(({ status }) => status).sort(), ["fulfilled", "rejected"]);
    const failed = results.find((result) => result.status === "rejected");
    assert.match(String(failed?.reason), /another process already listens/);
  });

  test("launch fails with an old program", async (t) => {
    const socket = join(await newDirectory(t), "api.sock");
    const launched = launch(socket, { command: [...FAKE_PROGRAM, "old"] });
    await assert.rejects(launched, /the version of this package or a later one: error: unexpected/);
  });

  // The process behind a wrapper, such as sudo, would otherwise remain and serve at the socket.
  test("a failed launch asks the process to end", async (t) => {
    const directory = await newDirectory(t);
    const output = await open(join(directory, "output"), "w");
    t.after(() => output.close());
    const options = { command: [...FAKE_PROGRAM, "polite"], patienceMs: 2000, stdout: output.fd };
    await assert.rejects(launch(join(directory, "api.sock"), options), /no response within/);
    assert.equal(await readFile(join(directory, "output"), "utf8"), "ready\nasked to end\n");
  });

  test("kill also ends Kiln behind a wrapper", async (t) => {
    // A shell does not pass a signal on. Without a VM, the wrapper must do so.
    for (const [script, vm] of [
      ['"$0" "$@" & wait', "web"],
      ['trap \'kill $!\' TERM; "$0" "$@" & wait; wait', ""],
      ['exec "$0" "$@"', "web"],
    ] as const) {
      const socket = join(await newDirectory(t), "api.sock");
      const command = ["/bin/sh", "-c", script, ...FAKE_PROGRAM];
      const env = { ...process.env, KILN_FAKE_VM: vm };
      const vmm = await launch(socket, { command, env });
      assert.equal((await vmm.vms()).length, vm ? 1 : 0);
      await vmm.kill();
      await assert.rejects(connectOnce(socket), { code: "ECONNREFUSED" }, script);
    }
  });

  test("launch reports the error", async (t) => {
    const directory = await newDirectory(t);
    const attempt = (command: string[], options = {}) =>
      launch(join(directory, "api.sock"), { command, ...options });
    await assert.rejects(attempt([...FAKE_PROGRAM, "fail"]), (error) => {
      assert(error instanceof LaunchError);
      assert.match(error.message, /ended with 1: error: no KVM$/);
      return true;
    });
    const options = { patienceMs: 100, stdout: "ignore" };
    await assert.rejects(
      attempt([...FAKE_PROGRAM, "sleep"], options),
      /no response within 100 ms$/,
    );
    await assert.rejects(attempt(["/no/kiln"]), LaunchError);
    // In the jail, the path is short enough for Kiln.
    const jail = { root: join(directory, "x".repeat(110)), user: 1000 };
    await assert.rejects(launchInJail(jail, { command: ["/no/kiln"] }), /bytes exceeds the limit/);
    await mkdir(join(directory, "api.sock"));
  });

  test("a socket can begin with a hyphen", async () => {
    const command = ["/bin/sh", "-c", 'echo "$@" >&2; exit 1', "sh"];
    await assert.rejects(
      launch("-web.sock", { command }),
      /serve --socket=-web\.sock --launch-id=[0-9a-f]{16}$/,
    );
  });
});

test("a jail is converted to arguments", () => {
  const jail: Jail = {
    root: "/srv/web",
    user: 1000,
    group: 36,
    socket: "/api.sock",
    networkNamespace: "/run/netns/web",
    controlGroup: "kiln/web",
    controlGroupLimits: { "memory.max": "1G", "pids.max": "64" },
    openFiles: 512,
    fileSize: "10GiB",
  };
  assert.equal(
    jailArguments(jail).join(" "),
    "jail --root=/srv/web --user 1000:36 --socket=/api.sock " +
      "--network-namespace=/run/netns/web --cgroup=kiln/web " +
      "--cgroup-limit memory.max=1G --cgroup-limit pids.max=64 " +
      "--open-files 512 --file-size 10GiB",
  );
  const small: Jail = { root: "/srv/web", user: 1000 };
  assert.equal(
    jailArguments(small).join(" "),
    "jail --root=/srv/web --user 1000 --socket=/run/api.sock",
  );
  for (const [path, expected] of [
    ["/run/api.sock", "/srv/web/run/api.sock"],
    ["disk", "/srv/web/disk"],
    ["/../../etc/shadow", "/srv/web/etc/shadow"],
  ] as const) {
    assert.equal(pathInJail(small, path), expected);
  }
});

test("sizes are converted to strings", () => {
  const sizes = { "0B": 0, "4KiB": 4096, "1536 MiB": 1536 * 2 ** 20, "2TiB": 2 ** 41 };
  for (const [text, size] of Object.entries(sizes)) {
    assert.equal(parseSize(text), size);
  }
  for (const text of ["", "MiB", "-1B", "1", "1MB", "1.5GiB", "1iB"]) {
    assert.throws(() => parseSize(text), RangeError, text);
  }
});
