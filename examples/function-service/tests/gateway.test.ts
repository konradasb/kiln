import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer, type RequestListener, type Server } from "node:http";
import { type AddressInfo, connect } from "node:net";
import { type TestContext, test } from "node:test";

import { createGateway } from "../source/gateway.ts";
import { InstancePool } from "../source/instance-pool.ts";

/** Starts a server until the end of the test, and returns its port. */
async function listen(t: TestContext, server: Server): Promise<number> {
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => {
    server.closeAllConnections();
    server.close();
  });
  return (server.address() as AddressInfo).port;
}

/** Starts a gateway for the function `echo`, which is a server on this host instead of in a VM. */
async function serve(
  t: TestContext,
  handle: RequestListener,
  { maxInstances = 1, requestLimitMs = 10_000 } = {},
) {
  const port = await listen(t, createServer(handle));
  const errors: unknown[] = [];
  const report = (error: unknown) => errors.push(error);
  let ended = 0;
  const start = async () => ({
    connect: async () => connect(port, "127.0.0.1"),
    end: async () => {
      ended += 1;
    },
  });
  const pool = new InstancePool(start, { maxInstances, idleMs: 60_000 }, report);
  t.after(() => pool.close());
  const gateway = createGateway(new Set(["echo"]), pool, requestLimitMs, report);
  const address = `http://127.0.0.1:${await listen(t, gateway)}`;
  return { address, errors, ended: () => ended };
}

test("a request and its response pass through", async (t) => {
  const { address } = await serve(t, (request, response) => {
    response.writeHead(201, { "X-Path": request.url, "X-Sent": request.headers["x-custom"] });
    request.pipe(response);
  });
  const body = "x".repeat(1 << 20);
  const options = { method: "POST", body, headers: { "X-Custom": "value" } };
  for (const [path, seen] of [
    ["/echo/a/b?c=d", "/a/b?c=d"],
    ["/echo?c=d", "/?c=d"],
    ["/echo", "/"],
  ]) {
    const response = await fetch(`${address}${path}`, options);
    assert.equal(response.status, 201);
    assert.equal(response.headers.get("X-Path"), seen);
    assert.equal(response.headers.get("X-Sent"), "value");
    assert.equal(await response.text(), body);
  }
});

test("an unknown function does not start an instance", async (t) => {
  const { address } = await serve(t, () => assert.fail("a request arrived"));
  for (const path of ["/", "/other", "/echo.snapshot/", "/..%2Fecho"]) {
    assert.equal((await fetch(`${address}${path}`)).status, 404);
  }
});

test("a function that ends the connection results in 502", async (t) => {
  const { address, errors, ended } = await serve(t, (request) => request.socket.destroy());
  const response = await fetch(`${address}/echo`);
  assert.equal(response.status, 502);
  assert.deepEqual(await response.json(), { error: "the function failed" });
  assert.deepEqual([errors.length, ended()], [1, 1]);
});

test("a function that does not respond results in 504", async (t) => {
  const { address, ended } = await serve(t, () => {}, { requestLimitMs: 50 });
  assert.equal((await fetch(`${address}/echo`)).status, 504);
  assert.equal(ended(), 1);
});

test("too many requests result in 503", async (t) => {
  const { promise: arrived, resolve: arrive } = Promise.withResolvers<void>();
  const { promise: finish, resolve: allowEnd } = Promise.withResolvers<void>();
  const { address } = await serve(t, async (_request, response) => {
    arrive();
    await finish;
    response.end("done");
  });
  const first = fetch(`${address}/echo`);
  await arrived;
  assert.equal((await fetch(`${address}/echo`)).status, 503);
  allowEnd();
  assert.equal(await (await first).text(), "done");
});
