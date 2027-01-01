/** A Kiln process and an agent for tests, whose responses a test chooses. */

import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TestContext } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";

import { Agent, type AgentOptions, Client } from "../src/index.js";
import { AgentConnection, MessageKind } from "../src/messages.js";

/** A stand-in for `kiln relay`. It writes `file N` to the passed file with position N. */
export const FAKE_PROGRAM = [process.execPath, join(import.meta.dirname, "fake-program.js")];

/**
 * Returns a client for the same process whose relay never becomes ready, for example because it waits
 * for a socket in use. The function waits until the relay has started.
 */
export async function withEndlessRelay(
  t: TestContext,
  { socket = "" }: Client,
): Promise<{ client: Client; untilItStarts: () => Promise<void> }> {
  const started = join(await newDirectory(t), "started");
  const untilItStarts = async () => {
    while (!existsSync(started)) {
      await sleep(5);
    }
  };
  const command = ["/bin/sh", "-c", `: >'${started}'; exec sleep 60`];
  return { client: new Client(socket, { command }), untilItStarts };
}

export const NOT_FOUND = {
  type: "https://x/errors.md#kiln-e0302",
  title: "There is no such VM",
  status: 404,
  code: "KILN-E0302",
  detail: "There is no VM `web`.",
  fix: "Look.",
};

/** A spec that does not fit into the buffers of a connection. */
export const LARGE_SPEC = { name: "web", boot: { kernel: "a".repeat(2 << 20) } };

/** Refuses a request after its first bytes, like Kiln if the request is too large. */
export function refuseEarly(connection: Socket): void {
  connection.once("data", () => {
    connection.write(bytesOf([413, { ...NOT_FOUND, status: 413, code: "KILN-E0704" }]), () =>
      connection.destroy(),
    );
  });
}

/** Returns an event in the stream of a VM. */
export function event(id: number, type: string, more: object = {}): string {
  return `data:${JSON.stringify({ id, time: "2026-12-23T01:02:03Z", type, ...more })}\n\n`;
}

/** Returns all items. */
export async function collect<T>(items: AsyncIterable<T>): Promise<T[]> {
  const collected: T[] = [];
  for await (const item of items) {
    collected.push(item);
  }
  return collected;
}

/** Returns a VM as Kiln describes it, with an unknown field of a future version. */
export function vmDocument(disks: object[] = []) {
  const spec = { name: "web", memory: { size: "128MiB" }, disks, future: 1 };
  return { name: "web", state: "running", process: { id: 7 }, spec };
}

/** Returns the header of an empty overlay for a disk of one page, in a version of the format. */
export function overlayHeader(version = 2): Buffer {
  const header = Buffer.alloc(4096);
  header.write("KILN-OVL");
  header.writeUInt32LE(version, 8);
  header.writeUInt32LE(8, 16);
  header.fill(7, 24, 40);
  if (version === 2) {
    // The data begins at 1 MiB, and the base has the size of the disk.
    header.writeUInt32LE(1 << 20, 56);
    header.writeUInt32LE(8, 64);
  }
  return header;
}

/** A request that the fake process received. */
export interface ReceivedRequest {
  line: string;
  headers: Record<string, string>;
  // biome-ignore lint/suspicious/noExplicitAny: a test knows what it sent
  body: any;
}

/** A status and a document, or all bytes of the response. */
export type Answer = [status: number, document: unknown] | string | Buffer;

/** Returns a new directory, which is removed after the test. */
export async function newDirectory(t: TestContext): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "kiln"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}

/** Calls a function with each connection to a new socket. Returns the path of the socket. */
export async function serve(
  t: TestContext,
  handle: (connection: Socket) => unknown,
): Promise<string> {
  const path = join(await newDirectory(t), "socket");
  const failures: unknown[] = [];
  const connections = new Set<Socket>();
  const server = createServer((connection) => {
    connections.add(connection);
    // The client may leave at any time.
    connection.on("error", () => {});
    Promise.resolve(handle(connection)).catch((error) => failures.push(error));
  });
  await new Promise<void>((resolve) => server.listen(path, resolve));
  t.after(() => {
    server.close();
    for (const connection of connections) {
      connection.destroy();
    }
    assert.deepEqual(failures, []);
  });
  return path;
}

/** Returns a client for a fake process, and the requests that the process receives. */
export async function fakeKiln(
  t: TestContext,
  respond: (request: ReceivedRequest) => Answer | Promise<Answer>,
): Promise<{ client: Client; requests: ReceivedRequest[] }> {
  const requests: ReceivedRequest[] = [];
  const socket = await serve(t, answering(respond, requests));
  return { client: new Client(socket, { timeoutMs: 10_000, command: FAKE_PROGRAM }), requests };
}

/** Returns the connection handler of a fake process, and adds its request to a list. */
export function answering(
  respond: (request: ReceivedRequest) => Answer | Promise<Answer>,
  requests: ReceivedRequest[],
): (connection: Socket) => Promise<void> {
  return async (connection) => {
    const request = await readRequest(connection);
    if (request !== undefined) {
      requests.push(request);
      connection.end(bytesOf(await respond(request)));
    }
  };
}

function bytesOf(answer: Answer): string | Buffer {
  if (!Array.isArray(answer)) {
    return answer;
  }
  const [status, document] = answer;
  const body = typeof document === "string" ? document : JSON.stringify(document);
  return `HTTP/1.1 ${status} X\r\nContent-Length: ${Buffer.byteLength(body)}\r\n\r\n${body}`;
}

/** Reads a request, or returns undefined after a connection without a request. */
async function readRequest(connection: Socket): Promise<ReceivedRequest | undefined> {
  let content = "";
  for await (const text of connection.setEncoding("utf8").iterator({ destroyOnReturn: false })) {
    content += text;
    const end = content.indexOf("\r\n\r\n");
    if (end < 0) {
      continue;
    }
    const [line = "", ...fields] = content.slice(0, end).split("\r\n");
    const headers = Object.fromEntries(fields.map((field) => field.split(": ", 2)));
    const body = content.slice(end + 4);
    if (Buffer.byteLength(body) >= Number(headers["Content-Length"])) {
      const document = body === "" ? undefined : JSON.parse(body);
      return { line: line.replace(/ HTTP\/1\.1$/, ""), headers, body: document };
    }
  }
  return undefined;
}

/** The guest's end of a connection to the agent. */
export class FakeGuest {
  readonly #socket: Socket;
  readonly #connection: AgentConnection;

  constructor(socket: Socket) {
    this.#socket = socket;
    this.#connection = new AgentConnection(socket);
  }

  /** Receives the next message, and compares it. */
  async expect(kind: number, content: string | object): Promise<void> {
    const message = await this.#connection.receive();
    const text = message.content.toString();
    const received = typeof content === "string" ? text : JSON.parse(text);
    assert.deepEqual([message.kind, received], [kind, content]);
  }

  /** Receives the content of the next message. */
  async receive(): Promise<string> {
    return (await this.#connection.receive()).content.toString();
  }

  /** Receives data until its end. Returns its size, or undefined if it is incomplete. */
  async receiveInput(): Promise<number | undefined> {
    let size = 0;
    try {
      while (true) {
        const { length } = await this.receive();
        if (length === 0) {
          return size;
        }
        size += length;
      }
    } catch {
      return undefined;
    }
  }

  /** Sends a message. */
  async say(kind: number, content: string | object): Promise<void> {
    await this.#connection.send(kind, typeof content === "string" ? Buffer.from(content) : content);
  }

  /** Sends arbitrary bytes, and closes the connection. */
  sayLast(bytes: Uint8Array): void {
    this.#socket.end(bytes);
  }

  /** Waits until the client has left. */
  async untilItLeaves(): Promise<void> {
    while (true) {
      try {
        await this.#connection.receive();
      } catch {
        return;
      }
    }
  }
}

/** Returns an agent whose end of each connection a function handles. */
export async function fakeAgent(
  t: TestContext,
  converse: (guest: FakeGuest) => Promise<void>,
  options?: AgentOptions,
): Promise<Agent> {
  const socket = await serve(t, async (connection) => {
    const line = "connect 1023\n";
    await new Promise((resolve) => connection.once("readable", resolve));
    const received = connection.read(line.length);
    if (received === null) {
      // The time limit of the client may end between its connection and its first line.
      connection.destroy();
      return;
    }
    assert.equal(received.toString(), line);
    connection.write("connected\n");
    await converse(new FakeGuest(connection));
  });
  return new Agent(socket, options);
}

export { MessageKind };
