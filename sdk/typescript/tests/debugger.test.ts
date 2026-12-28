import assert from "node:assert/strict";
import { once } from "node:events";
import type { Socket } from "node:net";
import { after, before, describe, type TestContext, test } from "node:test";

import { Client, ErrorCode, InvalidResponseError, ProblemError } from "../src/index.js";
import {
  createCertificates,
  credentials,
  removeCertificates,
  serveAsGateway,
} from "./encrypted.js";
import { answering, serve } from "./fakes.js";

const ACCEPTED = "HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-debugger\r\n\r\n";

const ATTACHED = {
  type: "https://x/errors.md#kiln-e0315",
  title: "A debugger is attached to the VM",
  status: 409,
  code: "KILN-E0315",
  detail: "The VM `web` has a debugger.",
  fix: "Detach it.",
};

/** Returns a client of a VM on this host, and one of a VM behind a gateway. */
async function clients(t: TestContext, handle: (connection: Socket) => unknown): Promise<Client[]> {
  const options = { timeoutMs: 10_000 };
  const { hostAuthority } = credentials();
  const address = await serveAsGateway(t, handle);
  return [
    new Client(await serve(t, handle), options),
    await Client.remote(address, { token: "token-1", hostAuthority }, options),
  ];
}

/** Answers the request for a debugger with this response. */
async function accept(connection: Socket, response: string): Promise<void> {
  const [request] = await once(connection, "data");
  const [line, ...headers] = request.toString().split("\r\n");
  if (line !== "GET /v1/vms/web/debugger HTTP/1.1" || !headers.includes("Upgrade: kiln-debugger")) {
    // Without this, the client would wait until its time limit.
    connection.destroy();
    assert.fail(`unexpected request: ${line}, ${headers}`);
  }
  connection.write(response);
}

describe("debuggers", () => {
  before(createCertificates);
  after(removeCertificates);

  test("a debugger exchanges packets", async (t) => {
    const handle = async (connection: Socket) => {
      // The first byte of the protocol arrives together with the response.
      await accept(connection, `${ACCEPTED}+`);
      const [packet] = await once(connection, "data");
      connection.end(packet);
    };
    for (const client of await clients(t, handle)) {
      const controller = new AbortController();
      const connection = await client.debugger("web", { signal: controller.signal });
      // The signal no longer applies.
      controller.abort();
      connection.write("$?#3f");
      // The VM ends the connection after its reply.
      assert.equal((await connection.toArray()).join(""), "+$?#3f");
    }
  });

  test("a closed debugger detaches", async (t) => {
    const ended: Promise<unknown>[] = [];
    const handle = async (connection: Socket) => {
      ended.push(once(connection, "close"));
      await accept(connection, ACCEPTED);
    };
    for (const client of await clients(t, handle)) {
      (await client.debugger("web")).end();
      (await client.debugger("web")).destroy();
    }
    assert.equal(ended.length, 4);
    await Promise.all(ended);
  });

  test("a second debugger is refused", async (t) => {
    const refuse = answering(() => [409, ATTACHED], []);
    for (const client of await clients(t, refuse)) {
      await assert.rejects(client.debugger("web"), (error) => {
        assert.ok(error instanceof ProblemError);
        assert.equal(error.code, ErrorCode.DebuggerAttached);
        return true;
      });
    }
  });

  test("a response without an upgrade is invalid", async (t) => {
    const handle = answering(() => [200, {}], []);
    for (const client of await clients(t, handle)) {
      await assert.rejects(client.debugger("web"), InvalidResponseError);
    }
  });
});
