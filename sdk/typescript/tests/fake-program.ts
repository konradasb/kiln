/**
 * A stand-in for the program `kiln` in tests.
 *
 * As `relay` it connects its standard streams to a socket, and writes `file N` to the passed file with
 * position N. As `serve` it accepts connections until a client sends something.
 */

import { existsSync, writeSync } from "node:fs";
import { connect, createServer } from "node:net";

const [command, option = "", ...rest] = process.argv.slice(2);
const socket = option.slice("--socket=".length);

/** The longest life of the process. An aborted test leaves no process behind for long. */
const LIFETIME_MS = 60_000;

function relay(): void {
  const files = rest.filter((argument) => argument !== "--pass");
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
    if (networks.length > 0) {
      console.log(JSON.stringify(networks));
    }
    for (const [position, file] of files.entries()) {
      if (file.startsWith("listen=")) {
        const path = file.slice("listen=".length);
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
    process.once("SIGTERM", () => connection.end());
    process.stdin.pipe(connection, { end: false });
    connection.pipe(process.stdout);
    // This leaves the new sockets behind, as the real command does.
    connection.on("end", () => process.stdout.end(() => process.exit()));
  });
}

setTimeout(() => process.exit(4), LIFETIME_MS).unref();

switch (command) {
  case "relay":
    relay();
    break;
  case "serve":
    createServer((connection) => connection.on("data", () => process.exit(3))).listen(socket);
    break;
  case "fail":
    console.error("error: no KVM");
    process.exitCode = 1;
    break;
  case "sleep":
    setTimeout(() => {}, LIFETIME_MS);
}
