import assert from "node:assert/strict";
import type { Socket } from "node:net";
import { after, before, describe, type TestContext, test } from "node:test";
import { inspect } from "node:util";

import {
  AccessDeniedError,
  Client,
  InvalidResponseError,
  KilnError,
  NotConnectedError,
  type TokenCredentials,
} from "../src/index.js";
import { parseRemoteAddress } from "../src/remote-address.js";
import {
  createCertificates,
  credentials,
  removeCertificates,
  serveAsGateway,
  serveRemotely,
} from "./encrypted.js";
import { type Answer, answering, type ReceivedRequest, vmDocument } from "./fakes.js";

const TOKEN = "hidden-1.a/b==";

function tokenCredentials(token = TOKEN): TokenCredentials {
  return { token: `${token}\n`, hostAuthority: credentials().hostAuthority };
}

/** Returns a client for the path `/team` of a gateway that requires the token. */
async function gatewayClient(
  t: TestContext,
  respond: (request: ReceivedRequest) => Answer,
  token = TOKEN,
): Promise<{ client: Client; address: string; requests: ReceivedRequest[] }> {
  const requests: ReceivedRequest[] = [];
  const verify = (request: ReceivedRequest): Answer => {
    const authorization = request.headers.Authorization ?? "";
    // A careless server repeats the token.
    return authorization === `Bearer ${TOKEN}` ? respond(request) : [401, authorization];
  };
  const address = await serveAsGateway(t, answering(verify, requests));
  const options = { timeoutMs: 10_000 };
  const url = `https://${address}/team/`;
  return { client: await Client.remote(url, tokenCredentials(token), options), address, requests };
}

/** Asserts that a value does not show the token, however deep it is printed. */
function assertHidden(value: unknown): void {
  const text = inspect(value, { depth: null, showHidden: true, maxStringLength: null });
  assert.ok(!text.includes("hidden-"), "the token is visible");
}

describe("access tokens", () => {
  before(createCertificates);
  after(removeCertificates);

  test("a gateway receives the token and the path", async (t) => {
    const { client, address, requests } = await gatewayClient(t, () => [200, vmDocument()]);
    const traced = client.withTraceContext(`00-${"1".repeat(32)}-${"2".repeat(16)}-01`);
    assert.equal((await traced.pause("web")).name, "web");
    const [request] = requests;
    assert.equal(request?.line, "POST /team/v1/vms/web/pause");
    assert.equal(request.headers.Host, address);
    assert.ok(request.headers.traceparent);
  });

  test("a certificate and a path are possible", async (t) => {
    const requests: ReceivedRequest[] = [];
    const address = await serveRemotely(
      t,
      answering(() => [200, { vms: [] }], requests),
    );
    const client = await Client.remote(`https://${address}/team`, credentials());
    assert.deepEqual(await client.vms(), []);
    assert.equal(requests[0]?.line, "GET /team/v1/vms");
    assert.equal(requests[0].headers.Authorization, undefined);
  });

  test("responses of a gateway are understood", async (t) => {
    const chunked = "HTTP/1.1 200 X\r\nTransfer-Encoding: chunked\r\n\r\n";
    const answers: Answer[] = [
      `${chunked}5\r\n{"vms\r\n5\r\n":[]}\r\n0\r\n\r\n`,
      "HTTP/1.1 307 X\r\nLocation: /team/v1/vms\r\nContent-Length: 0\r\n\r\n",
      [502, "<html>"],
      [502, { message: "no VM" }],
    ];
    const { client } = await gatewayClient(t, () => answers.shift() ?? "");
    assert.deepEqual(await client.vms(), []);
    for (const status of [307, 502, 502]) {
      await assert.rejects(
        client.vms(),
        (error) =>
          error instanceof InvalidResponseError && error.message.includes(`status ${status}`),
      );
    }
    assert.equal(answers.length, 0);
  });

  test("upgraded connections carry the token", async (t) => {
    const address = await serveAsGateway(t, (connection: Socket) => {
      connection.once("data", (content) => {
        const request = content.toString();
        assert.match(request, /^GET \/team\/v1\/vms\/web\//);
        assert.ok(request.includes(`\r\nAuthorization: Bearer ${TOKEN}\r\n`));
        connection.write("HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln\r\n\r\n");
        const echo = () => connection.once("data", (input) => connection.end(input));
        if (request.includes("/vsock")) {
          connection.once("data", () => {
            connection.write("connected\n");
            echo();
          });
        } else {
          echo();
        }
      });
    });
    const client = await Client.remote(`https://${address}/team`, tokenCredentials());
    for (const connection of [
      await client.console("web"),
      await client.debugger("web"),
      await client.connectToGuest("web", 80),
    ]) {
      assertHidden(connection);
      connection.write("hello");
      assert.equal((await connection.toArray()).join(""), "hello");
    }
  });

  test("a snapshot stream does not show the token", async (t) => {
    const { client } = await gatewayClient(t, ({ line }) =>
      line.startsWith("GET")
        ? [200, vmDocument()]
        : "HTTP/1.1 200 X\r\nContent-Length: 9\r\n\r\nstream",
    );
    const stream = await client.streamSnapshot("web");
    assertHidden(stream);
    const pieces: Buffer[] = [];
    // The gateway has closed the connection early.
    await assert.rejects(async () => {
      for await (const piece of stream) {
        pieces.push(piece);
      }
    });
    assert.equal(Buffer.concat(pieces).toString(), "stream");
  });

  test("a refused token is not repeated", async (t) => {
    const { client } = await gatewayClient(t, () => assert.fail("accepted"), "hidden-2");
    assertHidden(client);
    for (const request of [client.vms(), client.console("web")]) {
      await assert.rejects(request, (error) => {
        assertHidden(error);
        return error instanceof AccessDeniedError;
      });
    }
  });

  test("only a verified host receives the token", async (t) => {
    const requests: ReceivedRequest[] = [];
    const address = await serveAsGateway(
      t,
      answering(() => [200, { vms: [] }], requests),
    );
    const { hostAuthority } = credentials("client", "other");
    for (const invalid of [{ token: TOKEN, hostAuthority }, { token: TOKEN }]) {
      const client = await Client.remote(address, invalid);
      await assert.rejects(client.vms(), (error) => {
        assertHidden(error);
        return error instanceof NotConnectedError;
      });
    }
    assert.equal(requests.length, 0);
  });

  test("an invalid token is refused", async () => {
    for (const token of ["", "\n", "hidden-b c", "hidden-\r\nHost: b", "hidden-\u00e4"]) {
      await assert.rejects(Client.remote("a.b:1", { token }), (error) => {
        assertHidden(error);
        return error instanceof RangeError;
      });
    }
    const invalid = { token: TOKEN, hostAuthority: "/nothing" };
    await assert.rejects(Client.remote("a.b:1", invalid), KilnError);
  });
});

describe("parseRemoteAddress", () => {
  test("an address can be a URL", () => {
    const cases: [string, string, number, string, string][] = [
      ["10.0.0.2:7443", "10.0.0.2", 7443, "10.0.0.2:7443", ""],
      ["https://a.b", "a.b", 443, "a.b", ""],
      ["https://a.b:443/", "a.b", 443, "a.b", ""],
      ["https://a.b:8443/c", "a.b", 8443, "a.b:8443", "/c"],
      ["https://[::1]/c/d/", "::1", 443, "[::1]", "/c/d"],
      ["https://[::1]:1", "::1", 1, "[::1]:1", ""],
    ];
    for (const [text, host, port, hostHeader, basePath] of cases) {
      assert.deepEqual(parseRemoteAddress(text), { host, port, hostHeader, basePath }, text);
    }
    for (const text of [
      ...["a.b:1/c", "https://", "https:///a", "https://a.b:/", "https://a.b//", "https://a.b/."],
      ...["https://a.b/c//d", "https://a.b/c/../d", "https://a.b/%2e%2e", "https://a.b/c d"],
      ...["https://a.b/c\r\nd: e", "https://a.b/c\n", "https://a b/", "http://127.0.0.1:80"],
    ]) {
      assert.throws(() => parseRemoteAddress(text), RangeError, text);
    }
  });

  test("a secret in an address is not repeated", () => {
    for (const text of [
      ...["https://user:hidden-1@a.b/", "user:hidden-1@a.b:443"],
      ...["https://a.b/?token=hidden-1", "https://a.b/#hidden-1"],
    ]) {
      assert.throws(
        () => parseRemoteAddress(text),
        (error) => {
          assertHidden(error);
          return error instanceof RangeError;
        },
      );
    }
  });
});
