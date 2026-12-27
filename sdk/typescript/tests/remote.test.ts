import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { readdir, readFile } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, type TestContext, test } from "node:test";
import { createServer as createTlsServer } from "node:tls";
import { promisify } from "node:util";
import { crc32 } from "node:zlib";

import {
  Client,
  ConnectionLostError,
  type Credentials,
  ErrorCode,
  InvalidResponseError,
  KilnError,
  NotConnectedError,
  NotPossibleRemotelyError,
  ProblemError,
} from "../src/index.js";
import { storeSnapshot } from "../src/snapshot-stream.js";
import {
  type Answer,
  answering,
  fakeKiln,
  NOT_FOUND,
  newDirectory,
  type ReceivedRequest,
  vmDocument,
} from "./fakes.js";

const CREATE_CERTIFICATES = `
authority() {
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
        -subj "/CN=$1" -keyout $1.key -out $1.pem
}
sign() {
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
        -subj "/CN=$1" -keyout $1.key -out $1.csr
    openssl x509 -req -in $1.csr -CA $2.pem -CAkey $2.key -set_serial $3 -days 2 \
        -extfile extensions -out $1.pem
}
set -e
echo "subjectAltName=IP:127.0.0.1" >extensions
authority ours
authority other
sign host ours 1
sign client ours 2
sign stranger other 3
`;

const HEAD = "HTTP/1.1 200 X\r\nConnection: close\r\n\r\n";

const STATE = {
  kiln_snapshot: 2,
  id: "s2",
  parent: "s1",
  kiln: "1.0.0",
  architecture: "x86_64",
  created: "2026-12-23T01:02:03Z",
  memory_bytes: 12_288,
  page_bytes: 4096,
  disks: [{ id: "a", contents: "full" }],
};

function file(name: string, bytes: number): string {
  return `${JSON.stringify({ file: { name, bytes } })}\n`;
}

function data(position: number, content: string): string {
  return `${JSON.stringify({ data: { position, bytes: content.length } })}\n${content}`;
}

function stream(...records: string[]): string {
  const content = `{"kiln_snapshot_stream":1}\n${records.join("")}`;
  return `${content}{"end":{"crc32":"${crc32(content).toString(16).padStart(8, "0")}"}}\n`;
}

function state(changes: object = {}): string {
  const content = `${JSON.stringify({ ...STATE, ...changes })}\n{}\n`;
  return file("state", content.length) + data(0, content);
}

const PAGES = file("changed-pages", 1);
const MEMORY = file("memory", 12_288);
const VALID = stream(
  ...[state(), PAGES, data(0, "\x02"), MEMORY, data(4096, "m".repeat(4096))],
  ...[file("disk-a", 5), data(0, "di"), data(3, "k")],
);

let certificates = "";

function credentials(name = "client", trusted = "ours"): Credentials {
  return {
    certificate: join(certificates, `${name}.pem`),
    key: join(certificates, `${name}.key`),
    hostAuthority: join(certificates, `${trusted}.pem`),
  };
}

/** Starts a host, and returns its address. */
async function serveRemotely(
  t: TestContext,
  handle: (connection: Socket) => unknown,
): Promise<string> {
  const failures: unknown[] = [];
  const connections = new Set<Socket>();
  const [cert, key, ca] = await Promise.all(
    ["host.pem", "host.key", "ours.pem"].map((name) => readFile(join(certificates, name))),
  );
  const options = { cert, key, ca, requestCert: true, rejectUnauthorized: true };
  const server = createTlsServer(options, (connection) => {
    connections.add(connection);
    connection.on("error", () => {});
    Promise.resolve(handle(connection)).catch((error) => failures.push(error));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  t.after(() => {
    server.close();
    for (const connection of connections) {
      connection.destroy();
    }
    assert.deepEqual(failures, []);
  });
  const address = server.address();
  assert.ok(address !== null && typeof address === "object");
  return `127.0.0.1:${address.port}`;
}

/** Returns a client for a remote process with these responses. */
async function remoteKiln(
  t: TestContext,
  respond: (request: ReceivedRequest) => Answer,
): Promise<Client> {
  const address = await serveRemotely(t, answering(respond, []));
  return Client.remote(address, credentials(), { timeoutMs: 10_000 });
}

/** Returns a client for a VM whose snapshot is this stream. */
function remoteSnapshot(t: TestContext, content: string): Promise<Client> {
  return remoteKiln(t, ({ line, body }) => {
    if (line.startsWith("GET")) {
      return [200, vmDocument([{ id: "a", path: "/a", temporary_overlay: "/tmp" }])];
    }
    assert.deepEqual(body, { stream: { parent: "s1", disks: ["a"] } });
    return HEAD + content;
  });
}

async function* piecesOf(content: string, size: number): AsyncGenerator<Buffer> {
  for (let start = 0; start < content.length; start += size) {
    yield Buffer.from(content.slice(start, start + size));
  }
}

describe("Client.remote", () => {
  before(async () => {
    certificates = mkdtempSync(join(tmpdir(), "kiln"));
    await promisify(execFile)("sh", ["-c", CREATE_CERTIFICATES], { cwd: certificates });
  });
  after(() => rmSync(certificates, { recursive: true }));

  test("a remote VM answers", async (t) => {
    const client = await remoteKiln(t, ({ line }) =>
      line.endsWith("/pause") ? [200, vmDocument()] : [404, NOT_FOUND],
    );
    assert.equal((await client.pause("web")).name, "web");
    await assert.rejects(
      client.vm("other"),
      (error) => error instanceof ProblemError && error.code === ErrorCode.VmNotFound,
    );
    assert.equal(client.socket, undefined);
  });

  test("events end with the connection", async (t) => {
    const event = { id: 1, time: "2026-12-23T01:02:03Z", type: "started" };
    const client = await remoteKiln(t, () => `${HEAD}data:${JSON.stringify(event)}\n\n`);
    const ids = [];
    for await (const { id } of client.events("web")) {
      ids.push(id);
    }
    assert.deepEqual(ids, [1]);
  });

  test("a console carries both directions", async (t) => {
    const address = await serveRemotely(t, (connection) => {
      connection.once("data", () => {
        connection.write("HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-console\r\n\r\n");
        connection.write("login: ");
        connection.once("data", (input) => connection.end(input));
      });
    });
    const client = await Client.remote(address, credentials());
    const console = await client.console("web");
    console.write("root\n");
    let output = "";
    for await (const text of console.setEncoding("utf8")) {
      output += text;
    }
    assert.equal(output, "login: root\n");
  });

  test("a migration reaches another host", async (t) => {
    let report: (text: string) => void;
    const arrived = new Promise<string>((resolve) => {
      report = resolve;
    });
    const address = await serveRemotely(t, (connection) => {
      connection.once("data", () => {
        connection.write(
          "HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-migration\r\n\r\n",
        );
        connection.once("data", (state) => report(state.toString()));
      });
    });
    const destination = await Client.remote(address, credentials());
    const { client: source } = await fakeKiln(t, () => [200, vmDocument()]);
    assert.equal((await source.migrate("web", destination)).name, "web");
    assert.equal(await arrived, "file 0");
    await assert.rejects(destination.migrate("web", source), NotPossibleRemotelyError);
  });

  test("programs in a remote guest are reachable", async (t) => {
    const answers = ["refused port-closed\n", "connected\nhello "];
    const address = await serveRemotely(t, (connection) => {
      connection.once("data", (request) => {
        assert.match(request.toString(), /^GET \/v1\/vms\/web\/vsock HTTP\/1.1\r\n/);
        connection.write("HTTP/1.1 101 X\r\nConnection: upgrade\r\nUpgrade: kiln-vsock\r\n\r\n");
        connection.once("data", (line) => {
          assert.equal(line.toString(), "connect 80\n");
          connection.write(answers.shift() ?? "");
          if (answers.length > 0) {
            connection.end();
          } else {
            connection.once("data", (input) => connection.end(input));
          }
        });
      });
    });
    const client = await Client.remote(address, credentials());
    const program = await client.connectToGuest("web", 80);
    program.write("you");
    assert.equal((await program.toArray()).join(""), "hello you");
  });

  test("both ends need the right authority", async (t) => {
    const address = await serveRemotely(
      t,
      answering(() => [200, { vms: [] }], []),
    );
    assert.deepEqual(await (await Client.remote(address, credentials())).vms(), []);
    const distrustful = await Client.remote(address, credentials("client", "other"));
    await assert.rejects(distrustful.vms(), NotConnectedError);
    const stranger = await Client.remote(address, credentials("stranger"));
    await assert.rejects(stranger.vms(), ConnectionLostError);
  });

  test("a remote client needs an address and credentials", async () => {
    for (const address of ["", "host", "host:", ":1", "host:65536", "host:x", "::1:7443"]) {
      await assert.rejects(Client.remote(address, credentials()), RangeError, address);
    }
    await Client.remote("[::1]:7443", credentials());
    for (const invalid of [
      credentials("nothing"),
      credentials("client", "nothing"),
      { ...credentials(), key: credentials("stranger").key },
      { ...credentials(), hostAuthority: credentials().key },
    ]) {
      await assert.rejects(Client.remote("host:1", invalid), KilnError);
    }
  });

  test("a silent host does not exceed the time limit", async (t) => {
    const connections: Socket[] = [];
    const server = createServer((connection) => connections.push(connection));
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    t.after(() => {
      server.close();
      for (const connection of connections) {
        connection.destroy();
      }
    });
    const address = server.address();
    assert.ok(address !== null && typeof address === "object");
    const options = { timeoutMs: 30 };
    const client = await Client.remote(`127.0.0.1:${address.port}`, credentials(), options);
    await assert.rejects(client.vms(), { name: "TimeoutError" });
    await assert.rejects(client.vms({ signal: AbortSignal.abort(new Error("enough")) }), /enough/);
  });

  test("open files are not sent to another host", async () => {
    const client = await Client.remote("127.0.0.1:1", credentials());
    const spec = { boot: { kernel: "/dev/fd/0" } };
    await assert.rejects(client.create(spec), NotPossibleRemotelyError);
    await assert.rejects(client.recordWorkingSet("web", "/nothing"), NotPossibleRemotelyError);
    await assert.rejects(client.fork("web", []), NotPossibleRemotelyError);
  });

  test("a dump is stored on this host", async (t) => {
    const notes = "OSRELEASE=6.18.53\n";
    const complete = Buffer.alloc(8192);
    complete.write("\x7fELF");
    complete.writeUInt16LE(2, 56);
    const segments = [
      [4, 1024, notes.length],
      [1, 4096, 4096],
    ] as const;
    for (const [index, [kind, position, size]] of segments.entries()) {
      const entry = 64 + index * 56;
      complete.writeUInt32LE(kind, entry);
      complete.writeUInt32LE(position, entry + 8);
      complete.writeUInt32LE(size, entry + 32);
    }
    complete.write(notes, 1024);
    const path = join(await newDirectory(t), "web.core");
    for (const size of [8192, 8191, 100, 0]) {
      const client = await remoteKiln(t, ({ body }) => {
        assert.deepEqual(body, { stream: {} });
        return HEAD + complete.toString("latin1", 0, size);
      });
      const dump = client.createDump("web", path);
      if (size === complete.length) {
        assert.equal((await dump).kernel, "6.18.53");
        assert.ok(complete.equals(await readFile(path)));
        rmSync(path);
      } else {
        await assert.rejects(dump, InvalidResponseError);
        await assert.rejects(readFile(path), { code: "ENOENT" });
      }
    }
  });

  test("a snapshot is stored on this host", async (t) => {
    const directory = join(await newDirectory(t), "snapshot");
    const client = await remoteSnapshot(t, VALID);
    const snapshot = await client.snapshot("web", directory, { changesSince: "s1" });
    const { id, parent, memory_size, disks } = snapshot;
    assert.deepEqual([id, parent, memory_size, disks], ["s2", "s1", "12KiB", ["a"]]);
    const names = (await readdir(directory)).sort();
    assert.deepEqual(names, ["changed-pages", "disk-a", "memory", "state"]);
    const gap = "\0".repeat(4096);
    const memory = await readFile(join(directory, "memory"), "utf8");
    assert.ok(memory === gap + "m".repeat(4096) + gap);
    assert.equal(await readFile(join(directory, "disk-a"), "utf8"), "di\0k\0");
    const [header = ""] = (await readFile(join(directory, "state"), "utf8")).split("\n");
    assert.deepEqual(JSON.parse(header), STATE);
  });

  test("a stream arrives unchanged", async (t) => {
    const client = await remoteSnapshot(t, VALID);
    let content = "";
    const stream = await client.streamSnapshot("web", { changesSince: "s1" });
    for await (const text of stream.setEncoding("utf8")) {
      content += text;
    }
    assert.equal(content, VALID);
  });

  test("a stream can arrive in pieces of any size", async (t) => {
    const parent = await newDirectory(t);
    for (const size of [1, 7, 4096]) {
      const directory = join(parent, String(size));
      assert.equal((await storeSnapshot(piecesOf(VALID, size), directory)).id, "s2");
      assert.equal(await readFile(join(directory, "disk-a"), "utf8"), "di\0k\0");
    }
  });

  test("a damaged stream leaves no files", async (t) => {
    const invalid = InvalidResponseError;
    const cases: Record<string, [string, typeof KilnError]> = {
      nothing: ["", ConnectionLostError],
      "no stream": ["hello\n", invalid],
      "newer format": ['{"kiln_snapshot_stream":2}\n', invalid],
      "endless line": ["x".repeat(100_000), invalid],
      "cut in a line": [VALID.slice(0, -3), ConnectionLostError],
      "cut in data": [VALID.slice(0, -60), ConnectionLostError],
      "changed byte": [VALID.replace("mmm", "mnm"), invalid],
      "unknown record": [stream(state(), '{"other":1}\n'), invalid],
      "no object": [stream("[]\n"), invalid],
      "no state": [stream(MEMORY), invalid],
      "gap in the state": [stream(file("state", 9), data(1, "x")), invalid],
      "missing file": [stream(state(), PAGES, MEMORY), invalid],
      "wrong order": [stream(state(), MEMORY), invalid],
      "wrong size": [stream(state(), PAGES, file("memory", 1)), invalid],
      "negative size": [stream(state(), file("changed-pages", -1)), invalid],
      "data past the end": [stream(state(), PAGES, data(0, "xx")), invalid],
      "data twice": [stream(state(), PAGES, data(0, "x"), data(0, "x")), invalid],
      "disk twice": [stream(state({ disks: [{ id: "a" }, { id: "a" }] })), invalid],
      "path as a disk": [stream(state({ disks: [{ id: "/../a" }] })), invalid],
      "number as a disk": [stream(state({ disks: [{ id: 1 }] })), invalid],
      "no disk": [stream(state({ disks: [null] })), invalid],
      "no ID": [stream(state({ id: null })), invalid],
    };
    const parent = await newDirectory(t);
    const directory = join(parent, "snapshot");
    for (const [name, [content, error]] of Object.entries(cases)) {
      await assert.rejects(storeSnapshot(piecesOf(content, 1000), directory), error, name);
      assert.deepEqual(await readdir(parent), [], name);
    }
    const client = await remoteSnapshot(t, VALID.slice(0, -60));
    const snapshot = client.snapshot("web", directory, { changesSince: "s1" });
    await assert.rejects(snapshot, ConnectionLostError);
    assert.deepEqual(await readdir(parent), []);
  });
});
