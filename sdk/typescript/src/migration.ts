/** The connection to the destination of a migration. */

import { mkdtemp, rm } from "node:fs/promises";
import { createServer, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { connectToSocket, type Target, upgradeWith } from "./connection.js";
import type { ReceiveVm, SpecOverrides } from "./documents.js";

/**
 * Prepares a process for the arrival of a VM. Returns the connection for it, which is always a Unix
 * socket, because a TLS connection cannot be passed to another process.
 */
export async function connectToDestination(
  destination: Target,
  overrides: SpecOverrides,
  signal?: AbortSignal,
): Promise<Socket> {
  const document: ReceiveVm = { overrides };
  const connection = await upgradeWith(
    destination,
    { method: "POST", path: "/v1/migrations", document },
    "kiln-migration",
    signal,
  );
  return typeof destination.server === "string" ? connection : relayConnection(connection);
}

/** Returns a Unix socket that stands for a TLS connection. Each of the two ends with the other. */
async function relayConnection(encrypted: Socket): Promise<Socket> {
  // The host can disappear at any time. An error without a listener would end this program.
  encrypted.on("error", () => {});
  try {
    const [user, relayEnd] = await socketPair();
    if (encrypted.destroyed) {
      relayEnd.destroy();
      return user;
    }
    encrypted.pipe(relayEnd).pipe(encrypted);
    encrypted.on("error", () => relayEnd.destroy()).on("close", () => relayEnd.destroySoon());
    relayEnd.on("error", () => encrypted.destroy()).on("close", () => encrypted.destroySoon());
    return user;
  } catch (error) {
    encrypted.destroy();
    throw error;
  }
}

/** Returns two connected Unix sockets. Node.js has no `socketpair`. */
async function socketPair(): Promise<[Socket, Socket]> {
  // Only this user can access the directory, so nobody else can connect.
  const directory = await mkdtemp(join(tmpdir(), "kiln-"));
  const server = createServer();
  try {
    const path = join(directory, "socket");
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject).listen(path, resolve);
    });
    const accepted = new Promise<Socket>((resolve) => server.once("connection", resolve));
    const connected = await connectToSocket(path);
    return [connected, await accepted];
  } finally {
    server.close();
    await rm(directory, { recursive: true, force: true });
  }
}
