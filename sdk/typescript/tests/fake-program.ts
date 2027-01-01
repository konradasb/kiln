/**
 * A stand-in for the program `kiln` in tests.
 *
 * As `relay` it connects its standard streams to a socket, and writes `file N` to the passed file with
 * position N. In place of a new listening socket, it takes the socket at the same path with the suffix
 * `.child` if there is one. As `serve` it reports its version until a client requests something else.
 * With the variable `KILN_FAKE_VM`, it also reports the VM with this name, and ends with its deletion.
 */

import { existsSync, renameSync, writeSync } from "node:fs";
import { connect, createServer } from "node:net";

const [command, ...rest] = process.argv.slice(2);
const socket = optionValue("socket") ?? "";

/** The longest life of the process. An aborted test leaves no process behind for long. */
const LIFETIME_MS = 60_000;

/** The longest wait of `serve` for a socket in use. Kiln also waits for a short time. */
const SOCKET_PATIENCE_MS = 200;

/** Returns the value of an option. */
function optionValue(option: string): string | undefined {
  const start = `--${option}=`;
  return rest.find((argument) => argument.startsWith(start))?.slice(start.length);
}

function relay(): void {
  const files = rest.filter((_, position) => rest[position - 1] === "--pass");
  const connection = connect(socket);
  connection.on("error", () => {
    console.error("error: no process serves there\n  more: kiln explain KILN-E0307");
    process.exit(5);
  });
  connection.on("connect", async () => {
    let count = 0;
    const networks = files.flatMap((file, position) => {
      if (!file.startsWith("network=")) {
        return [];
      }
      // Each network has two files, so that later positions are shifted.
      const fd = position + count++;
      return { device: { fd }, rules: { fd: fd + 1 }, mtu: 1500, address: "10.1.2.3" };
    });
    for (const [position, file] of files.entries()) {
      if (file.startsWith("listen=")) {
        const path = file.slice("listen=".length);
        if (existsSync(`${path}.child`)) {
          renameSync(`${path}.child`, path);
          continue;
        }
        const server = createServer().on("error", () => {
          console.error(`error: cannot listen on ${path}\n  more: kiln explain KILN-E0106`);
          process.exit(1);
        });
        await new Promise<void>((resolve) => server.listen(path, resolve));
      } else if (file.startsWith("served=")) {
        const { path } = JSON.parse(file.slice("served=".length));
        if (!existsSync(path)) {
          console.error("error: no disk server\n  more: kiln explain KILN-E0423");
          process.exit(1);
        }
      } else if (file.startsWith("vhost-user=")) {
        const { socket } = JSON.parse(file.slice("vhost-user=".length));
        if (!existsSync(socket)) {
          console.error("error: no back end\n  more: kiln explain KILN-E0421");
          process.exit(1);
        }
      } else {
        try {
          writeSync(Number(file.slice("/dev/fd/".length)), `file ${position}`);
        } catch {
          // It was opened only for reading.
        }
      }
    }
    if (rest.includes("--report-ready")) {
      console.log(JSON.stringify(networks));
    }
    process.once("SIGTERM", () => connection.end());
    process.stdin.pipe(connection, { end: false });
    connection.pipe(process.stdout);
    // This leaves the new sockets behind, as the real command does.
    connection.on("end", () => process.stdout.end(() => process.exit()));
  });
}

/** Returns the description of a VM in this process. */
function vmDocument(name: string): unknown {
  return { name, state: "running", panicked: false, process: { id: process.pid }, spec: {} };
}

function serve(): void {
  const vm = process.env.KILN_FAKE_VM;
  const launch_id = optionValue("launch-id");
  const snapshot_format = { writes: 1, reads: [1] };
  const version = { version: "1.2.3", api: "1.4", features: [], snapshot_format, launch_id };
  const body = JSON.stringify(version);
  const server = createServer((connection) => {
    connection.on("error", () => {});
    connection.once("data", (request) => {
      const [method, path] = request.toString().split(" ");
      const respond = (body: string) =>
        connection.end(`HTTP/1.1 200 X\r\nContent-Length: ${body.length}\r\n\r\n${body}`);
      if (path === "/v1/version") {
        respond(body);
      } else if (vm === undefined) {
        process.exit(3);
      } else if (method === "DELETE" && path === `/v1/vms/${vm}`) {
        respond("");
        connection.on("close", () => process.exit());
      } else {
        respond(JSON.stringify({ vms: vm ? [vmDocument(vm)] : [] }));
      }
    });
  });
  const deadline = performance.now() + SOCKET_PATIENCE_MS;
  server.on("error", (error) => {
    if (performance.now() > deadline) {
      console.error(`error: ${error.message}`);
      process.exit(1);
    }
    setTimeout(() => server.listen(socket), 10);
  });
  server.listen(socket);
}

setTimeout(() => process.exit(4), LIFETIME_MS).unref();

switch (command) {
  case "relay":
    relay();
    break;
  case "serve":
    serve();
    break;
  case "slow":
    // Two concurrent launches thus find the socket free.
    setTimeout(serve, 200);
    break;
  case "old":
    console.error("error: unexpected argument '--launch-id' found");
    process.exitCode = 2;
    break;
  case "polite":
    process.once("SIGTERM", () => {
      writeSync(1, "asked to end\n");
      process.exit();
    });
    writeSync(1, "ready\n");
    setTimeout(() => {}, LIFETIME_MS);
    break;
  case "fail":
    console.error("error: no KVM");
    process.exitCode = 1;
    break;
  case "sleep":
    setTimeout(() => {}, LIFETIME_MS);
}
