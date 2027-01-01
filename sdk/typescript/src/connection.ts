/** HTTP requests to a Kiln process, over its Unix socket or to another host. */

import { request as httpRequest, type IncomingMessage } from "node:http";
import { connect, type Socket } from "node:net";
import { type Duplex, PassThrough, pipeline, type Readable } from "node:stream";

import { parseDocument } from "./checked-document.js";
import type { CreatedSocket } from "./created-socket.js";
import type { Problem } from "./documents.js";
import {
  AccessDeniedError,
  ConnectionLostError,
  InvalidResponseError,
  KilnError,
  NotConnectedError,
  NotPossibleRemotelyError,
  ProblemError,
} from "./errors.js";
import { ReceivedBytes } from "./received-bytes.js";
import { openRelay, type PassedFile, type Relay } from "./relay.js";
import { connectToHost, type RemoteHost } from "./remote.js";
import { checkLinks } from "./socket-path.js";
import { pause } from "./time-limit.js";

/** The maximum size of a response, in bytes. The process may be under the control of its guest. */
export const MAX_RESPONSE_SIZE = 16 << 20;

const BUSY_INTERVAL_MS = 1;

/**
 * The time limit for the outcome of a cancelled operation. Kiln itself waits for the destination of a
 * migration for no more than ten seconds.
 */
const OUTCOME_TIMEOUT_MS = 15_000;

/** The errors of a write to a connection that the peer has closed. macOS has all three. */
const ENDED_BY_PEER = ["EPIPE", "ECONNRESET", "ENOTCONN"];

/** Where requests go. */
export interface Target {
  /** The path of the Unix socket, or the host of a remote VM. */
  server: string | RemoteHost;
  /**
   * The Unix socket, if this program has created it. A connection to another socket at the same path
   * fails.
   */
  created?: CreatedSocket;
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
  /**
   * Whether the operation can be too late to cancel. The signal then ends only the request, and the
   * response is that of the operation. This needs `files`.
   */
  hasLateOutcome?: boolean;
  /** Called before the promise is rejected if the process has certainly not received the request. */
  onNotSent?: () => void;
}

/** Connects to a Unix socket, unless another user controls a symbolic link in its path. */
export async function connectToSocket(path: string, signal?: AbortSignal): Promise<Socket> {
  while (true) {
    signal?.throwIfAborted();
    try {
      checkLinks(path);
      return await connectOnce(path, signal);
    } catch (error) {
      signal?.throwIfAborted();
      if ((error as NodeJS.ErrnoException).code !== "EAGAIN") {
        throw new NotConnectedError(`cannot connect to ${path}: ${messageOf(error)}`, {
          cause: error,
        });
      }
      // The process has more connections waiting than it accepts at once.
      await pause(BUSY_INTERVAL_MS, signal);
    }
  }
}

/** Connects, or fails at once with `EAGAIN` if the accept queue of the process is full. */
export function connectOnce(path: string, signal?: AbortSignal): Promise<Socket> {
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
 * Keeps a socket open after a write to a peer that has closed the connection.
 *
 * A peer that refuses a request answers before it has read all of it, and then closes the connection.
 * Node.js would destroy the socket after the failed write, and with it the answer. Without an answer,
 * the socket ends. `onFailure` receives the error of each such write, which otherwise looks
 * successful. Returns a function that restores the behaviour of Node.js.
 */
export function readAfterFailedWrites(
  socket: Socket,
  onFailure: (error: Error) => void = () => {},
): () => void {
  const { _write: write, _writev: writev } = socket;
  type Done = (error?: Error | null) => void;
  const checked = (done: Done) => (error?: Error | null) => {
    if (error && ENDED_BY_PEER.includes((error as NodeJS.ErrnoException).code ?? "")) {
      onFailure(error);
      done();
    } else {
      done(error);
    }
  };
  const own: Pick<Socket, "_write" | "_writev"> = {
    _write: (chunk, encoding, done) => write.call(socket, chunk, encoding, checked(done)),
    _writev: (chunks, done) => writev?.call(socket, chunks, checked(done)),
  };
  Object.assign(socket, own);
  return () => {
    Object.assign(socket, { _write: write, _writev: writev });
  };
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
  const { response, upgraded } = await exchange(target, request, signal);
  if (upgraded !== undefined) {
    // The response has no end, so nobody may wait for its body.
    upgraded.destroy();
    throw new InvalidResponseError("the response unexpectedly switches to another protocol");
  }
  if (hasFailed(response)) {
    throw await errorIn(response, signal);
  }
  return response;
}

function hasFailed({ statusCode = 0 }: IncomingMessage): boolean {
  return statusCode >= 300;
}

/** Returns the error in the response to a request that failed. */
async function errorIn(response: IncomingMessage, signal?: AbortSignal): Promise<KilnError> {
  const { statusCode } = response;
  if (statusCode === 401) {
    // Only a gateway sends this status. Its text is not in the error, because it could repeat the
    // access token.
    response.destroy();
    return new AccessDeniedError(
      "the server refused the access token or the certificate of this client",
    );
  }
  const body = await readBody(response, signal);
  try {
    return new ProblemError(parseDocument<Problem>("Problem", body));
  } catch {
    // A gateway that cannot reach the VM may send a page for a browser.
    return new InvalidResponseError(`HTTP status ${statusCode} without a Kiln error`);
  }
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
  if (hasFailed(response)) {
    throw await errorIn(response, signal);
  }
  response.destroy();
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
  { method, path, headers, document, files = [], hasLateOutcome, onNotSent }: HttpRequest,
  signal?: AbortSignal,
): Promise<Exchange> {
  const { relay, socket } = await open(target, files, signal).catch((error) => {
    onNotSent?.();
    throw error;
  });
  // The stream of a relay ignores such failures itself.
  const stopReading = socket === undefined ? () => {} : readAfterFailedWrites(socket);
  const connection = relay?.stream ?? (socket as Socket);
  let timer: NodeJS.Timeout | undefined;
  const stopListening = onAbort(signal, (reason) => {
    if (hasLateOutcome && relay !== undefined) {
      relay.cancel();
      timer = setTimeout(() => connection.destroy(reason), OUTCOME_TIMEOUT_MS);
    } else {
      connection.destroy(reason);
    }
  });
  const stopWatching = () => {
    stopListening();
    clearTimeout(timer);
  };
  const { server } = target;
  const isLocal = typeof server === "string";
  try {
    // The relay has completed the document if it had to create networks.
    const body = document === undefined ? "" : JSON.stringify(document);
    return await new Promise<Exchange>((resolve, reject) => {
      const request = httpRequest({
        method,
        path: isLocal ? path : server.address.basePath + path,
        headers: {
          ...(isLocal ? { Host: "kiln" } : server.headers),
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
          Connection: "close",
          ...(target.traceparent === undefined ? {} : { traceparent: target.traceparent }),
          ...headers,
        },
        createConnection: () => connection,
      });
      // There can be more than one. After one that follows the response, Node.js ends the response,
      // as an incomplete one if its length is known.
      request.on("error", reject);
      request.once("response", (response) => {
        response.once("close", stopWatching);
        resolve({ response });
      });
      request.once("upgrade", (response, upgraded, head) => {
        stopWatching();
        stopReading();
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

/** Opens the connection for a request: a relay if there are files, and otherwise a socket. */
async function open(
  target: Target,
  files: readonly PassedFile[],
  signal?: AbortSignal,
): Promise<{ relay?: Relay; socket?: Socket }> {
  signal?.throwIfAborted();
  return files.length > 0
    ? { relay: await openRelay(socketOf(target), target.command, files, signal) }
    : { socket: await connectTo(target, signal) };
}

/** Returns the socket of a process on this host. Open files cannot be sent to another host. */
export function socketOf({ server }: Target): string {
  if (typeof server !== "string") {
    throw new NotPossibleRemotelyError("a remote VM cannot receive open files");
  }
  return server;
}

async function connectTo({ server, created }: Target, signal?: AbortSignal): Promise<Socket> {
  if (typeof server !== "string") {
    return connectToHost(server, signal);
  }
  const socket = await connectToSocket(server, signal);
  // The connection leads to the created socket if that is still at its path.
  if (created?.isPresent() === false) {
    socket.destroy();
    throw new NotConnectedError(`another process has replaced ${server}`);
  }
  return socket;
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
  const received = new ReceivedBytes();
  try {
    for await (const piece of response as AsyncIterable<Buffer>) {
      received.append(piece);
      if (received.size > MAX_RESPONSE_SIZE) {
        throw new InvalidResponseError(`the response has more than ${MAX_RESPONSE_SIZE} bytes`);
      }
    }
  } catch (error) {
    signal?.throwIfAborted();
    throw connectionError(error);
  }
  return received.content().toString();
}

/**
 * Returns the body of a response as a separate stream. The response refers to its request, so
 * printing it would show the access token.
 */
export function withoutRequest(response: IncomingMessage): Readable {
  const body = new PassThrough();
  // An error of the response reaches the reader of the body.
  pipeline(response, body, () => {});
  return body;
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
  // The reason can be null, for which a stream would only close, without an error.
  const listener = () => action(signal.reason || new Error("the operation was aborted"));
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
