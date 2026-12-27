/** HTTP requests to a Kiln process, over its Unix socket or to another host. */

import { request as httpRequest, type IncomingMessage } from "node:http";
import { connect, type Socket } from "node:net";
import type { Duplex } from "node:stream";
import { setTimeout as sleep } from "node:timers/promises";

import { parseDocument } from "./checked-document.js";
import type { Problem } from "./documents.js";
import {
  ConnectionLostError,
  InvalidResponseError,
  KilnError,
  NotConnectedError,
  NotPossibleRemotelyError,
  ProblemError,
} from "./errors.js";
import { openRelay, type PassedFile } from "./relay.js";
import { connectToHost, type RemoteHost } from "./remote.js";

/** The maximum size of a response, in bytes. The process may be under the control of its guest. */
export const MAX_RESPONSE_SIZE = 16 << 20;

const BUSY_INTERVAL_MS = 1;

/** Where requests go. */
export interface Target {
  /** The path of the Unix socket, or the host of a remote VM. */
  server: string | RemoteHost;
  /** The `kiln` program, with arguments that precede the command. */
  command: readonly string[];
  /** The trace context of all requests, if they belong to a trace. */
  traceparent?: string | undefined;
}

/** A request. */
export interface HttpRequest {
  method: "GET" | "POST" | "PATCH" | "PUT" | "DELETE";
  path: string;
  headers?: Record<string, string>;
  /** The document to send, if any. */
  document?: unknown;
  /** The open files that go with the request. */
  files?: readonly PassedFile[];
}

/** Connects to a Unix socket. */
export async function connectToSocket(path: string, signal?: AbortSignal): Promise<Socket> {
  while (true) {
    signal?.throwIfAborted();
    try {
      return await connectOnce(path, signal);
    } catch (error) {
      signal?.throwIfAborted();
      if ((error as NodeJS.ErrnoException).code !== "EAGAIN") {
        throw new NotConnectedError(`cannot connect to ${path}: ${messageOf(error)}`, {
          cause: error,
        });
      }
      // The process has more connections waiting than it accepts at once.
      await sleep(BUSY_INTERVAL_MS, undefined, { signal });
    }
  }
}

/** Connects, or fails at once if the socket is busy. */
function connectOnce(path: string, signal?: AbortSignal): Promise<Socket> {
  return new Promise((resolve, reject) => {
    const socket = connect({ path });
    const stopWatching = onAbort(signal, (reason) => socket.destroy(reason));
    socket.once("error", (error) => {
      stopWatching();
      reject(error);
    });
    socket.once("connect", () => {
      stopWatching();
      socket.removeAllListeners("error");
      resolve(socket);
    });
  });
}

/**
 * Sends a request, and returns the response once its headers have arrived. A problem is thrown.
 *
 * The signal also applies to the body of the response.
 */
export async function send(
  target: Target,
  request: HttpRequest,
  signal?: AbortSignal,
): Promise<IncomingMessage> {
  const { response } = await exchange(target, request, signal);
  if ((response.statusCode ?? 0) >= 300) {
    throw new ProblemError(parseDocument<Problem>("Problem", await readBody(response, signal)));
  }
  return response;
}

/** Has a process switch from HTTP to another protocol, and returns the connection. */
export function upgrade(
  target: Target,
  path: string,
  protocol: string,
  signal?: AbortSignal,
): Promise<Socket> {
  return upgradeWith(target, { method: "GET", path }, protocol, signal);
}

/** Sends a request that switches the connection to another protocol, and returns the connection. */
export async function upgradeWith(
  target: Target,
  request: HttpRequest,
  protocol: string,
  signal?: AbortSignal,
): Promise<Socket> {
  const headers = { Connection: "Upgrade", Upgrade: protocol };
  const { response, upgraded } = await exchange(target, { ...request, headers }, signal);
  if (upgraded !== undefined) {
    return upgraded as Socket;
  }
  const body = await readBody(response, signal);
  if ((response.statusCode ?? 0) >= 300) {
    throw new ProblemError(parseDocument<Problem>("Problem", body));
  }
  throw new InvalidResponseError(`the response does not switch to ${protocol}`);
}

/** A response, or the connection that it left for another protocol. */
interface Exchange {
  response: IncomingMessage;
  upgraded?: Duplex;
}

/** Sends a request over a connection of its own, and returns the response, whatever it is. */
async function exchange(
  target: Target,
  { method, path, headers, document, files = [] }: HttpRequest,
  signal?: AbortSignal,
): Promise<Exchange> {
  const relay =
    files.length > 0 ? await openRelay(socketOf(target), target.command, files, signal) : undefined;
  const connection = relay?.stream ?? (await connectTo(target, signal));
  const stopWatching = onAbort(signal, (reason) => connection.destroy(reason));
  // The relay has completed the document if it had to create networks.
  const body = document === undefined ? "" : JSON.stringify(document);
  try {
    return await new Promise<Exchange>((resolve, reject) => {
      const request = httpRequest({
        method,
        path,
        headers: {
          Host: "kiln",
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
          Connection: "close",
          ...(target.traceparent === undefined ? {} : { traceparent: target.traceparent }),
          ...headers,
        },
        createConnection: () => connection,
      });
      // There can be more than one. Those after the response reach its reader through the response.
      request.on("error", reject);
      request.once("response", (response) => {
        response.once("close", stopWatching);
        resolve({ response });
      });
      request.once("upgrade", (response, upgraded, head) => {
        stopWatching();
        upgraded.unshift(head);
        resolve({ response, upgraded });
      });
      request.end(body);
    });
  } catch (error) {
    stopWatching();
    connection.destroy();
    // A relay that has not ended could still pass the files on.
    const failure = await relay?.end();
    signal?.throwIfAborted();
    throw failure ?? connectionError(error);
  }
}

/** Returns the socket of a process on this host. Open files cannot be sent to another host. */
export function socketOf({ server }: Target): string {
  if (typeof server !== "string") {
    throw new NotPossibleRemotelyError("a remote VM cannot receive open files");
  }
  return server;
}

function connectTo({ server }: Target, signal?: AbortSignal): Promise<Socket> {
  return typeof server === "string"
    ? connectToSocket(server, signal)
    : connectToHost(server, signal);
}

/** Reads the document in a response. `name` is that of the type `T`. */
export async function readDocument<T>(
  name: string,
  response: IncomingMessage,
  signal?: AbortSignal,
): Promise<T> {
  return parseDocument<T>(name, await readBody(response, signal));
}

/** Reads all of a response as text. */
export async function readBody(response: IncomingMessage, signal?: AbortSignal): Promise<string> {
  const pieces: Buffer[] = [];
  let size = 0;
  try {
    for await (const piece of response as AsyncIterable<Buffer>) {
      pieces.push(piece);
      size += piece.length;
      if (size > MAX_RESPONSE_SIZE) {
        throw new InvalidResponseError(`the response has more than ${MAX_RESPONSE_SIZE} bytes`);
      }
    }
  } catch (error) {
    signal?.throwIfAborted();
    throw connectionError(error);
  }
  return Buffer.concat(pieces, size).toString();
}

/** Returns the error for a failure of a connection. */
export function connectionError(error: unknown): KilnError {
  if (error instanceof KilnError) {
    return error;
  }
  const { code = "" } = error as NodeJS.ErrnoException;
  if (code.startsWith("HPE_")) {
    return new InvalidResponseError(`the response is not HTTP: ${messageOf(error)}`, {
      cause: error,
    });
  }
  return new ConnectionLostError(`the connection ended early: ${messageOf(error)}`, {
    cause: error,
  });
}

/** Calls a function if a signal is aborted. Returns a function that stops this. */
export function onAbort(
  signal: AbortSignal | undefined,
  action: (reason: Error) => void,
): () => void {
  if (signal === undefined) {
    return () => {};
  }
  const listener = () => action(signal.reason);
  if (signal.aborted) {
    listener();
    return () => {};
  }
  signal.addEventListener("abort", listener, { once: true });
  return () => signal.removeEventListener("abort", listener);
}

/** Returns the message of anything that was thrown. */
export function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
