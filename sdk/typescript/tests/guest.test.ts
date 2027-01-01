import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { existsSync } from "node:fs";
import {
  chmod,
  lstat,
  mkdir,
  readdir,
  readFile,
  readlink,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { request as httpRequest } from "node:http";
import type { Socket } from "node:net";
import { join } from "node:path";
import { Duplex } from "node:stream";
import { text } from "node:stream/consumers";
import { pipeline } from "node:stream/promises";
import { describe, type TestContext, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { connectToSocket } from "../src/connection.js";
import { writeFile as writeGuestFile } from "../src/copies.js";
import { connectToPort } from "../src/guest.js";
import { GuestConnection as Connection } from "../src/guest-connection.js";
import {
  Agent,
  AgentError,
  AgentTooOldError,
  CommandError,
  ConnectionLostError,
  CopyTooLargeError,
  connectToGuest,
  type GuestConnection,
  GuestConnectionResetError,
  GuestFileNotFoundError,
  KilnError,
  OutputTooLargeError,
  PortClosedError,
} from "../src/index.js";
import { AgentConnection, MAX_CONTENT_SIZE } from "../src/messages.js";
import { type FakeGuest, fakeAgent, MessageKind, newDirectory, serve } from "./fakes.js";

const { Connected, Control, Ended, Entry, ErrorOutput, Input, Output, Refused, Request } =
  MessageKind;

/** Connects to a peer that sends this and closes the connection before it has read anything. */
async function connectToClosed(t: TestContext, content: string | Buffer): Promise<Socket> {
  const peers = new EventEmitter();
  const path = await serve(t, (connection) => {
    connection.once("close", () => peers.emit("closed"));
    connection.write(content, () => connection.destroy());
  });
  const closed = once(peers, "closed");
  const socket = await connectToSocket(path);
  await closed;
  return socket;
}

describe("connections", () => {
  /** Returns a vsock socket that sends these responses in order, and repeats the last one. */
  function answering(t: TestContext, ...answers: string[]): Promise<string> {
    return serve(t, (connection) => {
      connection.once("data", (request) => {
        assert.equal(request.toString(), "connect 80\n");
        connection.end((answers.length > 1 ? answers.shift() : answers[0]) ?? "");
      });
    });
  }

  test("a connection waits for a listener", async (t) => {
    const closed = "refused port-closed\n";
    const socket = await answering(t, closed, closed, "connected\nhello");
    const connection = await connectToGuest(socket, 80);
    assert.equal((await connection.toArray()).join(""), "hello");
  });

  test("a connection can outlive the output of the guest", async (t) => {
    const received = new EventEmitter();
    const socket = await serve(t, (connection) => {
      connection.allowHalfOpen = true;
      connection.once("data", async () => {
        connection.end("connected\n");
        received.emit("input", (await connection.toArray()).join(""));
      });
    });
    const connection = await connectToGuest(socket, 80);
    connection.allowHalfOpen = true;
    const input = once(received, "input");
    await once(connection.resume(), "end");
    connection.end("late");
    assert.deepEqual(await input, ["late"]);
  });

  test("a failed connection reports the reason", async (t) => {
    const closed = await answering(t, "refused port-closed\n");
    const signal = AbortSignal.timeout(500);
    await assert.rejects(connectToGuest(closed, 80, { signal }), PortClosedError);
    const silent = await serve(t, () => {});
    const timeout = { signal: AbortSignal.timeout(50) };
    await assert.rejects(connectToGuest(silent, 80, timeout), { name: "TimeoutError" });
    const reset = await answering(t, "refused reset\n");
    await assert.rejects(connectToGuest(reset, 80), /refused: reset/);
    await assert.rejects(connectToGuest(await answering(t, "conn"), 80), ConnectionLostError);
    const long = await answering(t, "x".repeat(1000));
    await assert.rejects(connectToGuest(long, 80), KilnError);
  });
});

test("a refusal can precede the request of a port", async (t) => {
  const refusal = "refused too-many-connections\n";
  const vsock = { open: () => connectToClosed(t, refusal), intervalMs: 1 };
  await assert.rejects(connectToPort(vsock, 80), /refused: too-many-connections/);
});

test("an abort needs no reason", { timeout: 10_000 }, async (t) => {
  const socket = await serve(t, () => {});
  const controller = new AbortController();
  setTimeout(() => controller.abort(null), 50);
  await assert.rejects(connectToGuest(socket, 80, { signal: controller.signal }), (reason) => {
    return reason === null;
  });
});

describe("servers", () => {
  /** Connects to a server that a function simulates. */
  async function connectTo(
    t: TestContext,
    converse: (guest: FakeGuest) => Promise<void>,
  ): Promise<GuestConnection> {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { connect: { port: 80 } });
      await guest.say(Connected, {});
      await converse(guest);
    });
    return agent.connect(80);
  }

  /** Returns an agent that refuses the first connections for these reasons. */
  function refusing(t: TestContext, reasons: string[]): Promise<Agent> {
    const converse = async (guest: FakeGuest) => {
      await guest.expect(Request, { connect: { port: 80 } });
      const reason = reasons.shift();
      await (reason === undefined
        ? guest.say(Connected, {})
        : guest.say(Refused, { reason, message: "no" }));
    };
    return fakeAgent(t, converse);
  }

  test("a server can respond after the end of the request", async (t) => {
    const size = 1_000_000;
    const connection = await connectTo(t, async (guest) => {
      assert.equal(await guest.receiveInput(), size);
      await guest.say(Output, "hello ");
      await guest.say(Output, "world");
      await guest.say(Output, "");
    });
    connection.end(Buffer.alloc(size));
    assert.equal(await text(connection), "hello world");
  });

  test("a server can respond before the end of the request", async (t) => {
    const connection = await connectTo(t, async (guest) => {
      await guest.say(Output, "hello");
      await guest.say(Output, "");
      assert.equal(await guest.receiveInput(), 4);
    });
    // An iterator would close the connection at the end.
    let received = "";
    connection.on("data", (piece) => {
      received += piece;
    });
    await once(connection, "end");
    assert.equal(received, "hello");
    connection.end("more");
    await once(connection, "close");
    assert.equal(connection.errored, null);
  });

  test("a lost connection is not the end of the data", async (t) => {
    const read = async (end: (guest: FakeGuest) => Promise<void> | void) => {
      const connection = await connectTo(t, async (guest) => {
        await guest.say(Output, "half");
        await end(guest);
      });
      return text(connection);
    };
    await assert.rejects(
      read((guest) => guest.sayLast(Buffer.from([]))),
      AgentError,
    );
    await assert.rejects(
      read((guest) => guest.say(Refused, { reason: "connection-reset", message: "reset" })),
      (error) => error instanceof GuestConnectionResetError && error.code === "ECONNRESET",
    );
    await assert.rejects(
      read((guest) => guest.say(Ended, { exited: 0 })),
      AgentError,
    );
  });

  test("a read directly after a full buffer receives more", async (t) => {
    const pieces = [Buffer.alloc(MAX_CONTENT_SIZE, "a"), Buffer.from("b"), Buffer.alloc(0)];
    const receive = async () => {
      const content = pieces.shift();
      return content ? { kind: Output, content } : new Promise(() => {});
    };
    const connection = new Connection({ receive, close() {} } as unknown as AgentConnection);
    let received = "";
    const push = connection.push.bind(connection);
    connection.push = (content) => {
      const hasRoom = push(content);
      // This is the first moment at which a program can read.
      queueMicrotask(() => {
        received += connection.read() ?? "";
      });
      return hasRoom;
    };
    connection.read(0);
    const timeLimit = setTimeout(() => connection.destroy(new Error("no more data")), 2000);
    t.after(() => clearTimeout(timeLimit));
    await once(connection, "end");
    assert.equal(received.length, MAX_CONTENT_SIZE + 1);
  });

  test("a destroyed connection is not the end of the data", async (t) => {
    const guests = new EventEmitter();
    const received = once(guests, "received");
    const connection = await connectTo(t, async (guest) => {
      guests.emit("received", await guest.receiveInput());
    });
    await new Promise((resolve) => connection.write("half", resolve));
    connection.destroy();
    assert.deepEqual(await received, [undefined]);
  });

  test("a connection waits for the server", async (t) => {
    const agent = await refusing(t, ["port-closed", "port-closed"]);
    (await agent.connect(80)).destroy();
  });

  test("a failed connection reports the reason", async (t) => {
    const refuse = async (guest: FakeGuest) => {
      // The client can lose its patience at any time, also before its request has arrived.
      await guest.receive().catch(() => undefined);
      await guest.say(Refused, { reason: "port-closed", message: "no" }).catch(() => undefined);
    };
    // Long enough for one answer on a busy host. Without an answer, the error is a timeout.
    const closed = await fakeAgent(t, refuse, { patienceMs: 1000 });
    await assert.rejects(closed.connect(80), PortClosedError);
    const old = await refusing(t, ["invalid-request"]);
    await assert.rejects(old.connect(80), AgentTooOldError);
    const silent = await fakeAgent(t, (guest) => guest.untilItLeaves(), { patienceMs: 50 });
    await assert.rejects(silent.connect(80), { name: "TimeoutError" });
    const signal = AbortSignal.timeout(20);
    await assert.rejects(silent.connect(80, { signal }), { name: "TimeoutError" });
  });

  for (const connectionHeader of ["close", "keep-alive"]) {
    test(`an HTTP client can use a connection with ${connectionHeader}`, async (t) => {
      const connection = await connectTo(t, async (guest) => {
        const request = await guest.receive();
        assert.match(request, /^GET \/page HTTP\/1.1\r\n/);
        const headers = `Connection: ${connectionHeader}\r\nContent-Length: 5`;
        await guest.say(Output, `HTTP/1.1 200 OK\r\n${headers}\r\n\r\nhello`);
        await guest.untilItLeaves();
      });
      const request = httpRequest({
        path: "/page",
        headers: { Connection: connectionHeader },
        createConnection: () => connection,
      });
      request.end();
      const [response] = await once(request, "response");
      assert.equal(await text(response), "hello");
      connection.destroy();
    });
  }
});

describe("commands", () => {
  test("a command has its input and output", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, {
        run: {
          program: "sort",
          arguments: ["-r"],
          environment: { A: "b" },
          directory: "/srv",
          user: "web",
        },
      });
      await guest.expect(Input, "input");
      await guest.expect(Input, "");
      await guest.say(ErrorOutput, "careful");
      await guest.say(Output, "one ");
      await guest.say(Output, "two");
      await guest.say(Ended, { exited: 3 });
    });
    const options = { input: "input", env: { A: "b" }, cwd: "/srv", user: "web" };
    const result = await agent.run(["sort", "-r"], options);
    const expected = { exitCode: 3, signal: null, stdout: "one two", stderr: "careful" };
    assert.deepEqual(result, expected);
    const strict = { ...options, check: true, encoding: "buffer" } as const;
    await assert.rejects(agent.run(["sort", "-r"], strict), (error) => {
      assert(error instanceof CommandError);
      assert.equal(error.message, "sort failed with 3");
      assert.deepEqual(error.result.stdout, Buffer.from("one two"));
      return true;
    });
  });

  test("a command can be signalled and resized", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      const terminal = { rows: 24, columns: 80 };
      await guest.expect(Request, { run: { program: "top", terminal } });
      await guest.expect(Control, { resize: { rows: 50, columns: 132 } });
      for (const signal of [10, 18, 28, 15]) {
        await guest.expect(Control, { signal });
      }
      await guest.say(Ended, { signalled: 15 });
    });
    await using command = await agent.start(["top"], { terminal: { rows: 24, columns: 80 } });
    await command.resize({ rows: 50, columns: 132 });
    // The first two have other numbers on macOS.
    await command.kill("SIGUSR1");
    await command.kill("SIGCONT");
    await command.kill(28);
    // The agent would end the command.
    for (const invalid of [0, 34, 1.5, "SIGINFO"] as const) {
      await assert.rejects(command.kill(invalid), RangeError);
    }
    await command.kill();
    assert.deepEqual(await command.wait(), { exitCode: null, signal: 15 });
    await command.kill();
  });

  test("a command ends with its signal", async (t) => {
    const agent = await fakeAgent(t, (guest) => guest.untilItLeaves());
    const signal = AbortSignal.timeout(100);
    await assert.rejects(agent.run(["sleep"], { signal }), { name: "TimeoutError" });
  });

  test("the start of a command ends with its signal", async (t) => {
    // The guest accepts the connection, and does not read the request.
    let interrupt: (error?: Error | null) => void = () => {};
    const connection = new Duplex({
      read() {},
      write(content, _encoding, done) {
        if (content.toString() === "connect 1023\n") {
          this.push("connected\n");
          done();
        } else {
          interrupt = done;
        }
      },
      // A socket also reports the write that its end interrupts.
      destroy(error, done) {
        done(error);
        interrupt(error);
      },
    });
    t.after(() => connection.destroy());
    const agent = new Agent({ open: async () => connection as Socket, intervalMs: 1 });
    const controller = new AbortController();
    const reason = new Error("enough");
    setTimeout(() => controller.abort(reason), 50);
    await assert.rejects(agent.start(["cat"], { signal: controller.signal }), reason);
  });

  test("a command sees the end of an input that failed", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { run: { program: "cat" } });
      await guest.expect(Input, "half");
      await guest.expect(Input, "");
      await guest.say(Ended, { exited: 0 });
    });
    await using command = await agent.start(["cat"], { signal: AbortSignal.timeout(2000) });
    const failure = new Error("the source failed");
    const source = async function* () {
      yield "half";
      throw failure;
    };
    await assert.rejects(pipeline(source, command.stdin), failure);
    assert.equal((await command.wait()).exitCode, 0);
  });

  test("a closed command leaves the guest", async (t) => {
    const guests = new EventEmitter();
    const departure = once(guests, "departure");
    const agent = await fakeAgent(t, async (guest) => {
      await guest.say(Output, "so far");
      await guest.untilItLeaves();
      guests.emit("departure");
    });
    await using command = await agent.start(["sleep"]);
    const [output] = await command.stdout.take(1).toArray();
    assert.equal(output.toString(), "so far");
    await command.close();
    await assert.rejects(command.wait(), AgentError);
    await departure;
  });

  test("a command waits while its output is not read", async (t) => {
    const size = 64 << 10;
    let sent = 0;
    const agent = await fakeAgent(t, async (guest) => {
      for (; sent < 200; sent += 1) {
        await guest.say(Output, "x".repeat(size));
      }
      await guest.say(Ended, { exited: 0 });
    });
    const command = await agent.start(["yes"]);
    await new Promise((resolve) => setTimeout(resolve, 100));
    assert(sent < 200, `${sent} messages were sent`);
    let received = 0;
    for await (const piece of command.stdout) {
      received += piece.length;
    }
    assert.equal(received, 200 * size);
    assert.equal((await command.wait()).exitCode, 0);
  });

  test("the output is limited", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { run: { program: "yes" } });
      await guest.say(Output, "123456");
      await guest.say(ErrorOutput, "1234");
      await guest.say(Ended, { exited: 0 });
    });
    for (const maxOutput of [undefined, 10, Number.POSITIVE_INFINITY]) {
      const { stdout, stderr } = await agent.run(["yes"], { maxOutput });
      assert.deepEqual([stdout, stderr], ["123456", "1234"]);
    }
    await assert.rejects(agent.run(["yes"], { maxOutput: 9 }), (error) => {
      assert(error instanceof OutputTooLargeError);
      assert.deepEqual([error.stdout, error.stderr], ["123456", "123"]);
      return true;
    });
    const command = await agent.start(["yes"], { maxOutput: 5 });
    command.stderr.resume();
    assert.equal(await text(command.stdout), "12345");
    await assert.rejects(command.wait(), OutputTooLargeError);
  });

  test("invalid messages of an agent are refused", async (t) => {
    const cases = {
      nothing: [],
      "invalid JSON": [7, 1, 0, 0, 0, 0x7b],
      "no object": [7, 1, 0, 0, 0, 0x35],
      "no ending": [7, 2, 0, 0, 0, 0x7b, 0x7d],
      "another kind": [0x63, 0, 0, 0, 0],
      "a huge message": [5, 0xff, 0xff, 0xff, 0xff],
      "half a message": [5, 9, 0, 0, 0, 0x7b],
    };
    for (const [name, bytes] of Object.entries(cases)) {
      const agent = await fakeAgent(t, async (guest) => {
        await guest.expect(Request, { run: { program: "id" } });
        await guest.expect(Input, "");
        guest.sayLast(Uint8Array.from(bytes));
      });
      await assert.rejects(agent.run(["id"]), AgentError, name);
    }
  });

  test("a refusal cannot control a terminal", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.say(Refused, { reason: "failed", message: "a\u001b[2J\u009b\nė" });
      await guest.untilItLeaves();
    });
    await assert.rejects(agent.run(["nothing"]), (error) => {
      assert(error instanceof AgentError);
      assert(error.message.endsWith(": a\ufffd[2J\ufffd\ufffdė"), error.message);
      return true;
    });
  });

  test("a refusal has a reason", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.say(Refused, { reason: "not-found", message: "no such program" });
      await guest.untilItLeaves();
    });
    await assert.rejects(agent.run(["nothing"]), (error) => {
      assert(error instanceof GuestFileNotFoundError);
      assert.match(error.message, /refused the request: no such program/);
      return true;
    });
    const target = join(await newDirectory(t), "copy");
    await assert.rejects(agent.copyOut("/nothing", target), GuestFileNotFoundError);
    await assert.rejects(agent.copyIn(import.meta.filename, "/x"), GuestFileNotFoundError);
  });

  test("unread input is not an error", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { run: { program: "true" } });
      await guest.say(Ended, { exited: 0 });
    });
    const { exitCode } = await agent.run(["true"], { input: Buffer.alloc(10_000_000) });
    assert.equal(exitCode, 0);
  });
});

const ROOT = '{"path":[],"kind":"directory","mode":493}';

describe("copies", () => {
  /** Returns an agent that sends this tree, and then reports success. */
  function sending(t: TestContext, ...messages: string[]) {
    return fakeAgent(t, async (guest: FakeGuest) => {
      await guest.expect(Request, { read_files: { path: "/srv/site" } });
      try {
        for (const message of messages) {
          await guest.say(message.startsWith("{") ? Entry : Output, message);
        }
        await guest.say(Ended, { exited: 0 });
      } catch {
        // The client leaves when it receives an invalid message.
      }
    });
  }

  test("a tree is copied in", async (t) => {
    const site = join(await newDirectory(t), "site");
    await mkdir(join(site, "a"), { recursive: true });
    await writeFile(join(site, "a/page"), "hello");
    await symlink("a/page", join(site, "link"));
    await chmod(join(site, "a/page"), 0o640);
    await chmod(join(site, "a"), 0o750);
    await chmod(site, 0o755);
    const mode = (await lstat(join(site, "link"))).mode & 0o777;
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { write_files: { path: "/srv", name: "site" } });
      await guest.expect(Entry, { path: [], kind: "directory", mode: 0o755 });
      await guest.expect(Entry, { path: ["a"], kind: "directory", mode: 0o750 });
      await guest.expect(Entry, { path: ["a", "page"], kind: "file", mode: 0o640 });
      await guest.expect(Input, "hello");
      await guest.expect(Entry, { path: ["link"], kind: "link", target: "a/page", mode });
      await guest.expect(Input, "");
      await guest.say(Ended, { exited: 0 });
    });
    await agent.copyIn(site, "/srv");
  });

  test("a link whose target is not UTF-8 is not copied", async (t) => {
    const site = join(await newDirectory(t), "site");
    await mkdir(site);
    await symlink(Buffer.from([0x61, 0xff]), join(site, "link"));
    const agent = await fakeAgent(t, (guest) => guest.untilItLeaves());
    await assert.rejects(agent.copyIn(site, "/srv"), /target of .*link is not valid UTF-8/);
  });

  // macOS does not permit such a name.
  test("a name that is not UTF-8 is not copied", {
    skip: process.platform !== "linux",
  }, async (t) => {
    const site = join(await newDirectory(t), "site");
    await mkdir(site);
    await writeFile(Buffer.concat([Buffer.from(join(site, "a")), Buffer.from([0xff])]), "");
    const agent = await fakeAgent(t, (guest) => guest.untilItLeaves());
    await assert.rejects(agent.copyIn(site, "/srv"), /name of .*a\ufffd is not valid UTF-8/);
  });

  test("a file is written", async (t) => {
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { write_files: { path: "/srv/job", name: "" } });
      await guest.expect(Entry, { path: [], kind: "file", mode: 0o700 });
      await guest.expect(Input, "x".repeat(MAX_CONTENT_SIZE));
      await guest.expect(Input, "x");
      await guest.expect(Input, "");
      await guest.say(Ended, { exited: 0 });
    });
    await agent.writeFile("/srv/job", "x".repeat(MAX_CONTENT_SIZE + 1), { mode: 0o700 });
  });

  test("a copy reports the reason of the end", async (t) => {
    const refusal = Buffer.from('?????{"reason":"not-permitted","message":"read-only"}');
    refusal.writeUInt8(Refused, 0);
    refusal.writeUInt32LE(refusal.length - 5, 1);
    const connection = new AgentConnection(await connectToClosed(t, refusal));
    const written = writeGuestFile(connection, "/etc/x", Buffer.from("content"), 0o644);
    await assert.rejects(written, /GuestPermissionError: .*read-only/);
  });

  test("a tree is copied out", async (t) => {
    const directory = await newDirectory(t);
    const agent = await sending(
      t,
      '{"path":[],"kind":"directory","mode":320}',
      '{"path":["page"],"kind":"file","mode":2541}',
      "hel",
      "lo",
      '{"path":["link"],"kind":"link","target":"/etc","mode":511}',
    );
    // The second copy replaces the first.
    await agent.copyOut("/srv/site", directory);
    await agent.copyOut("/srv/site", directory);
    const page = join(directory, "site/page");
    assert.equal(await readFile(page, "utf8"), "hello");
    assert.equal((await stat(page)).mode & 0o7000, 0);
    assert.equal(await readlink(join(directory, "site/link")), "/etc");
  });

  test("a path can end with a slash", async (t) => {
    const directory = await newDirectory(t);
    const agent = await sending(t, '{"path":[],"kind":"file","mode":420}', "x");
    for (const [index, ending] of ["", "/", "//", "/.", "/./"].entries()) {
      const copy = join(directory, `copy-${index}`);
      await agent.copyOut("/srv/site", copy + ending);
      assert.equal(await readFile(copy, "utf8"), "x");
    }
    const silent = await fakeAgent(t, async () => {});
    for (const name of ["/", ".", "/srv/..", "/srv/../"]) {
      await assert.rejects(silent.copyOut(name, directory), /valid name for a copy/, name);
    }
  });

  test("a copy without a file is an error", async (t) => {
    const agent = await sending(t);
    const target = join(await newDirectory(t), "copy");
    await assert.rejects(agent.copyOut("/srv/site", target), /sent no file/);
  });

  test("an early success does not hide that content is missing", async (t) => {
    const success = Buffer.from('?????{"exited":0}');
    success.writeUInt8(Ended, 0);
    success.writeUInt32LE(success.length - 5, 1);
    const connection = new AgentConnection(await connectToClosed(t, success));
    const written = writeGuestFile(connection, "/etc/x", Buffer.from("content"), 0o644);
    await assert.rejects(written, AgentError);
  });

  test("an invalid target of a link is an error of the agent", async (t) => {
    const link = JSON.stringify({ path: ["l"], kind: "link", mode: 0o777, target: "a\0b" });
    const agent = await sending(t, ROOT, link);
    const directory = await newDirectory(t);
    await assert.rejects(agent.copyOut("/srv/site", directory), AgentError);
    assert.deepEqual(await readdir(join(directory, "site")), []);
  });

  test("a file name of the guest cannot control a terminal", async (t) => {
    const name = "a\u001b[2J\u009b\n";
    const directory = JSON.stringify({ path: [name], kind: "directory", mode: 0o755 });
    for (const path of [[name], [name, "b", "c"], [`${name}/`]]) {
      const file = JSON.stringify({ path, kind: "file", mode: 0o644 });
      const agent = await sending(t, ROOT, directory, file);
      await assert.rejects(agent.copyOut("/srv/site", await newDirectory(t)), (error: Error) => {
        assert.doesNotMatch(error.message, /\p{Cc}/u);
        assert.doesNotMatch(String(error.stack).replaceAll("\n", ""), /\p{Cc}/u);
        return true;
      });
    }
  });

  test("a link cannot take the place of the copy", async (t) => {
    const directory = await newDirectory(t);
    const link = JSON.stringify({ path: [], kind: "link", mode: 0o777, target: "/tmp" });
    const agent = await sending(t, link);
    // A second copy to this path would follow the link.
    await assert.rejects(agent.copyOut("/srv/site", join(directory, "copy")), AgentError);
    assert.deepEqual(await readdir(directory), []);
  });

  test("a deep tree needs few open files", async (t) => {
    const depth = 50;
    const directory = await newDirectory(t);
    const page = join(directory, "d", ...Array(depth).fill("d"), "page");
    const highest = async () => Math.max(...(await readdir("/dev/fd")).map(Number));
    let opened = 0;
    const agent = await fakeAgent(t, async (guest) => {
      await guest.expect(Request, { read_files: { path: "/d" } });
      const before = await highest();
      const path: string[] = [];
      for (let level = 0; level <= depth; level++) {
        await guest.say(Entry, { path, kind: "directory", mode: 0o755 });
        path.push("d");
      }
      path.pop();
      await guest.say(Entry, { path: [...path, "page"], kind: "file", mode: 0o644 });
      while (!existsSync(page)) {
        await sleep(1);
      }
      // The page is open, and has the first descriptor that was unused.
      opened = (await highest()) - before;
      await guest.say(Ended, { exited: 0 });
    });
    await agent.copyOut("/d", directory);
    assert(opened < depth / 2, `${opened} files`);
  });

  test("the size of a copy is limited", async (t) => {
    const root = { path: [], kind: "directory", mode: 0o755 };
    const file = { path: [], kind: "file", mode: 0o644 };
    const empty = { ...file, path: ["empty"] };
    const copy = async (maxSize: number, messages: (string | object)[]) => {
      const agent = await fakeAgent(t, async (guest) => {
        await guest.expect(Request, { read_files: { path: "/srv/site" } });
        for (const message of messages) {
          await guest.say(typeof message === "string" ? Output : Entry, message);
        }
        await guest.say(Ended, { exited: 0 });
      });
      await agent.copyOut("/srv/site", await newDirectory(t), { maxSize });
    };
    await copy(5, [file, "123", "45"]);
    await copy(8192, [root, empty, empty]);
    await assert.rejects(copy(4, [file, "123", "45"]), CopyTooLargeError);
    // Each file counts, even if it replaces the previous one.
    await assert.rejects(copy(8192, [root, empty, empty, empty]), CopyTooLargeError);
  });

  test("a guest cannot write outside the copy", async (t) => {
    const directory = await newDirectory(t);
    const [outside, inside] = [join(directory, "outside"), join(directory, "inside")];
    const link = (path: string[], target: string) =>
      JSON.stringify({ path, kind: "link", mode: 511, target });
    const file = '{"path":["x"],"kind":"file","mode":420}';
    const through = '{"path":["l","x"],"kind":"file","mode":420}';
    const cases = {
      up: [ROOT, '{"path":["..","x"],"kind":"file","mode":420}', "x"],
      slash: [ROOT, '{"path":["../x"],"kind":"file","mode":420}', "x"],
      "no name": [ROOT, '{"path":[""],"kind":"file","mode":420}', "x"],
      "a number": [ROOT, '{"path":[1],"kind":"file","mode":420}', "x"],
      "no path": [ROOT, '{"kind":"file","mode":420}', "x"],
      "no mode": [ROOT, '{"path":["x"],"kind":"file"}', "x"],
      "no tree": [file, "x"],
      "no file": [ROOT, "x"],
      "no kind": [ROOT, '{"path":["x"],"kind":"device","mode":420}'],
      "far link": [ROOT, link(["l"], outside), through, "x"],
      "up link": [ROOT, link(["l"], ".."), through, "x"],
      "root link": [link([], outside), file, "x"],
      "replaced root": [ROOT, link([], outside)],
    };
    for (const [name, messages] of Object.entries(cases)) {
      await mkdir(outside);
      await mkdir(inside);
      const agent = await sending(t, ...messages);
      await assert.rejects(agent.copyOut("/srv/site", inside), name);
      assert.deepEqual(await readdir(outside), [], name);
      const created = await readdir(inside);
      assert(created.length === 0 || created.join() === "site", name);
      await rm(outside, { recursive: true });
      await rm(inside, { recursive: true });
    }
  });
});
