/**
 * The event stream of a VM, over several connections if necessary.
 *
 * The end of a connection is not the end of the VM. The process of the VM closes the streams of slow
 * clients, and a gateway can close any connection, for example after a time without events.
 */

import type { IncomingMessage } from "node:http";

import { parseDocument } from "./checked-document.js";
import { connectionError } from "./connection.js";
import { ErrorCode, type Event } from "./documents.js";
import {
  AccessDeniedError,
  ConnectionLostError,
  InvalidResponseError,
  NotConnectedError,
  ProblemError,
} from "./errors.js";
import { pause } from "./time-limit.js";

/** The maximum length of a line, in characters. */
const MAX_EVENT_SIZE = 1 << 20;

/** The number of consecutive attempts to open the stream before its error is final. */
const MAX_ATTEMPTS = 5;

/** The pause before the first attempt. Each further pause is twice as long. */
const FIRST_PAUSE_MS = 100;

/**
 * The maximum pause between two attempts. After a stream that has lasted for this time, the next pause
 * is the first one again.
 */
const MAX_PAUSE_MS = 5000;

/** What an event stream needs from its client. */
export interface EventSource {
  /** Requests the events after the one with this number. */
  request: (after: number | undefined) => Promise<IncomingMessage>;
  /** The number of the event before the first one. */
  after: number | undefined;
  /** Whether the VM is on another host. */
  isRemote: boolean;
  signal: AbortSignal | undefined;
}

/** The pauses between the attempts to open a stream. */
class Pauses {
  #nextMs = FIRST_PAUSE_MS;
  readonly #signal: AbortSignal | undefined;

  constructor(signal: AbortSignal | undefined) {
    this.#signal = signal;
  }

  async wait(): Promise<void> {
    const durationMs = this.#nextMs;
    this.#nextMs = Math.min(2 * durationMs, MAX_PAUSE_MS);
    await pause(durationMs, this.#signal);
  }

  reset(): void {
    this.#nextMs = FIRST_PAUSE_MS;
  }
}

/** Returns the events of a VM until it no longer exists. */
export async function* followEvents(source: EventSource): AsyncGenerator<Event, void, void> {
  const pauses = new Pauses(source.signal);
  let last = source.after;
  let response: IncomingMessage | undefined = await open(source, pauses);
  while (response !== undefined) {
    const opened = performance.now();
    for await (const event of eventsIn(response, source.signal)) {
      last = event.id;
      yield event;
    }
    if (performance.now() - opened >= MAX_PAUSE_MS) {
      pauses.reset();
    }
    response = await reopen(source, last, pauses);
  }
}

/**
 * Opens the stream for the first time. The process of the VM refuses it while it has too many streams,
 * which can change soon.
 */
async function open(source: EventSource, pauses: Pauses): Promise<IncomingMessage> {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await source.request(source.after);
    } catch (error) {
      const isFull = error instanceof ProblemError && error.code === ErrorCode.HostExhausted;
      if (!isFull || attempt === MAX_ATTEMPTS) {
        throw error;
      }
    }
    await pauses.wait();
  }
}

/** Opens the stream after the last event, or returns `undefined` if the VM no longer exists. */
async function reopen(
  source: EventSource,
  last: number | undefined,
  pauses: Pauses,
): Promise<IncomingMessage | undefined> {
  for (let attempt = 1; ; attempt += 1) {
    await pauses.wait();
    try {
      return await source.request(last);
    } catch (error) {
      source.signal?.throwIfAborted();
      if (isGone(error, source.isRemote)) {
        return undefined;
      }
      if (attempt === MAX_ATTEMPTS && isUnreachable(error, source.isRemote)) {
        return undefined;
      }
      if (attempt === MAX_ATTEMPTS || error instanceof AccessDeniedError) {
        throw error;
      }
    }
  }
}

/** Returns whether an error shows that the VM no longer exists, or has no process. */
function isGone(error: unknown, isRemote: boolean): boolean {
  if (error instanceof ProblemError) {
    return error.code === ErrorCode.VmNotFound;
  }
  // There is no cause if another process has replaced the socket.
  const codes = ["ENOENT", "ECONNREFUSED", undefined];
  return !isRemote && error instanceof NotConnectedError && codes.includes(causeOf(error));
}

/** Returns whether an error shows that a gateway has no connection to the VM, which may be gone. */
function isUnreachable(error: unknown, isRemote: boolean): boolean {
  return isRemote && (error instanceof ConnectionLostError || causeOf(error) === "ECONNREFUSED");
}

/** Returns the code of the system error that caused an error. */
function causeOf(error: unknown): string | undefined {
  const { cause } = error as { cause?: NodeJS.ErrnoException };
  return cause?.code;
}

/** Returns the events of one connection, until it ends. */
async function* eventsIn(
  response: IncomingMessage,
  signal: AbortSignal | undefined,
): AsyncGenerator<Event, void, void> {
  try {
    let rest = "";
    for await (const text of response.setEncoding("utf8") as AsyncIterable<string>) {
      // A search in all of an incomplete line would repeat for each piece of it.
      const lines = text.split("\n");
      lines[0] = rest + lines[0];
      rest = lines.pop() ?? "";
      if (rest.length > MAX_EVENT_SIZE) {
        throw new InvalidResponseError("an event exceeds the maximum size");
      }
      for (const line of lines) {
        // The document also contains the ID. All other lines are irrelevant.
        if (line.startsWith("data:")) {
          yield parseDocument<Event>("Event", line.slice("data:".length));
        }
      }
    }
    // An abort can look like the end of the response.
    signal?.throwIfAborted();
  } catch (error) {
    signal?.throwIfAborted();
    const failure = connectionError(error);
    if (!(failure instanceof ConnectionLostError)) {
      throw failure;
    }
  } finally {
    response.destroy();
  }
}
