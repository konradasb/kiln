/** Connections from the host to programs in a guest. */

import type { Socket } from "node:net";
import { setTimeout as sleep } from "node:timers/promises";

import type { RequestOptions } from "./client-options.js";
import { connectionError, connectToSocket, onAbort, readAfterFailedWrites } from "./connection.js";
import { ConnectionLostError, KilnError, PortClosedError } from "./errors.js";

/** The delay in milliseconds before another attempt to connect to a closed port. */
export const INTERVAL_MS = 2;

/** The same delay for a VM on another host, where each attempt needs a TLS handshake. */
export const REMOTE_INTERVAL_MS = 20;

const MAX_RESPONSE_SIZE = 256;

/** The access to the vsock of a guest. */
export interface GuestVsock {
  /** Opens a connection for the request of a port. */
  open(signal?: AbortSignal): Promise<Socket>;
  /** The delay in milliseconds before another attempt to connect to a closed port. */
  intervalMs: number;
}

/** Returns the access through the socket in `VsockSpec.socket`. */
export function vsockAt(path: string): GuestVsock {
  return { open: (signal) => connectToSocket(path, signal), intervalMs: INTERVAL_MS };
}

/**
 * Connects to a vsock port of a guest through the socket in `VsockSpec.socket`.
 *
 * This retries until a program in the guest listens on the port. After an abort, it rejects with a
 * {@link PortClosedError} if the guest is running, and with the reason of the signal if the guest does
 * not respond. The signal does not apply to the established connection. For a VM on another host, use
 * `Client.connectToGuest`.
 *
 * As usual in Node.js, the connection ends when the guest ends its output. To write after that, set
 * `allowHalfOpen` of the connection to `true`, and call `end` later.
 */
export function connectToGuest(
  vsock: string,
  port: number,
  options: RequestOptions = {},
): Promise<Socket> {
  return connectToPort(vsockAt(vsock), port, options.signal);
}

/** Connects to a port, and retries while the port is closed. */
export async function connectToPort(
  vsock: GuestVsock,
  port: number,
  signal?: AbortSignal,
): Promise<Socket> {
  let closed: PortClosedError | undefined;
  while (true) {
    try {
      return await connectOnce(vsock, port, signal);
    } catch (error) {
      // The last answer can arrive together with the abort.
      if (error instanceof PortClosedError) {
        closed = error;
      }
      if (signal?.aborted) {
        throw closed ?? signal.reason;
      }
      if (!(error instanceof PortClosedError)) {
        throw error;
      }
    }
    await sleep(vsock.intervalMs);
  }
}

async function connectOnce(vsock: GuestVsock, port: number, signal?: AbortSignal): Promise<Socket> {
  const socket = await vsock.open(signal);
  const stopWatching = onAbort(signal, (reason) => socket.destroy(reason));
  // The process can refuse the connection before it reads the request.
  const stopReading = readAfterFailedWrites(socket);
  try {
    socket.write(`connect ${port}\n`);
    const answer = await readLine(socket);
    if (answer === "connected") {
      return socket;
    }
    const reason = answer.replace(/^refused /, "");
    if (reason === "port-closed") {
      throw new PortClosedError(`no program in the guest listens on port ${port}`);
    }
    throw new KilnError(`the connection to port ${port} of the guest was refused: ${reason}`);
  } catch (error) {
    socket.destroy();
    throw connectionError(error);
  } finally {
    stopReading();
    stopWatching();
  }
}

/** Reads exactly one line, because the following bytes belong to the user of the connection. */
function readLine(socket: Socket): Promise<string> {
  return new Promise((resolve, reject) => {
    let line = Buffer.alloc(0);
    const finish = (action: () => void) => {
      socket.off("readable", read);
      socket.off("error", fail);
      socket.off("end", end);
      action();
    };
    const fail = (error: Error) => finish(() => reject(error));
    const end = () => fail(new ConnectionLostError("the connection ended early"));
    const read = () => {
      for (let piece = socket.read(); piece !== null; piece = socket.read()) {
        line = Buffer.concat([line, piece]);
        const length = line.indexOf("\n");
        if (length >= 0) {
          finish(() => {
            socket.unshift(line.subarray(length + 1));
            resolve(line.toString("utf8", 0, length));
          });
          return;
        }
        if (line.length > MAX_RESPONSE_SIZE) {
          fail(new KilnError("the response of the vsock socket is too long"));
          return;
        }
      }
    };
    socket.on("readable", read);
    socket.on("error", fail);
    socket.on("end", end);
  });
}
