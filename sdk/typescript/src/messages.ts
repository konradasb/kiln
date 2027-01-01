/** The messages of the agent in a guest. `docs/guest-agent.md` in Kiln's repository defines them. */

import type { Socket } from "node:net";

import { messageOf, readAfterFailedWrites } from "./connection.js";
import {
  AgentError,
  GuestConnectionResetError,
  GuestFileNotFoundError,
  GuestPermissionError,
  type KilnError,
  PortClosedError,
} from "./errors.js";

/** The maximum size of the content of a message, in bytes. */
export const MAX_CONTENT_SIZE = 64 << 10;

const HEADER_SIZE = 5;

/** The kinds of messages. */
export const MessageKind = {
  Request: 1,
  Control: 2,
  Entry: 3,
  Input: 4,
  Output: 5,
  ErrorOutput: 6,
  Ended: 7,
  Refused: 8,
  Connected: 9,
} as const;

/** A message of the guest. Its kind can be any number. */
export interface Message {
  kind: number;
  content: Buffer;
}

/** A connection to the agent. */
export class AgentConnection {
  readonly #socket: Socket;
  #error: Error | undefined;
  #writeError: Error | undefined;
  #wake: () => void = () => {};

  /** Takes over a connection to the port of the agent. */
  constructor(socket: Socket) {
    this.#socket = socket;
    socket.on("error", (error) => {
      this.#error = error;
    });
    // The agent can have sent a refusal or the result of a command before it closed the connection.
    readAfterFailedWrites(socket, (error) => {
      this.#writeError = error;
    });
    // These stay for good. A new listener would be called at once for bytes that are too few.
    for (const event of ["readable", "end", "close"]) {
      socket.on(event, () => this.#wake());
    }
  }

  /** Ends the connection. The agent then ends the command, if one runs. */
  close(reason?: Error): void {
    this.#socket.destroy(reason);
  }

  /** Sends a message, and waits while the connection is full. */
  async send(kind: number, content: Uint8Array | object): Promise<void> {
    const bytes =
      content instanceof Uint8Array ? content : Buffer.from(JSON.stringify(content), "utf8");
    if (bytes.length > MAX_CONTENT_SIZE) {
      throw new RangeError(`a message with ${bytes.length} bytes is too large`);
    }
    const header = Buffer.alloc(HEADER_SIZE);
    header.writeUInt8(kind, 0);
    header.writeUInt32LE(bytes.length, 1);
    await new Promise<void>((resolve, reject) => {
      const message = Buffer.concat([header, bytes]);
      this.#socket.write(message, (error) => {
        const failure = error ?? this.#writeError;
        failure === undefined ? resolve() : reject(this.#ended(failure));
      });
    });
  }

  /** Receives the next message. */
  async receive(): Promise<Message> {
    const header = await this.#receiveExactly(HEADER_SIZE);
    const size = header.readUInt32LE(1);
    if (size > MAX_CONTENT_SIZE) {
      throw new AgentError(`the message size of ${size} bytes exceeds the limit`);
    }
    const content = size === 0 ? Buffer.alloc(0) : await this.#receiveExactly(size);
    return { kind: header.readUInt8(0), content };
  }

  async #receiveExactly(size: number): Promise<Buffer> {
    while (true) {
      const content: Buffer | null = this.#socket.read(size);
      if (content?.length === size) {
        return content;
      }
      // At its end the socket returns the rest, which is too short.
      if (content !== null || this.#socket.readableEnded || this.#socket.destroyed) {
        throw this.#ended(this.#error);
      }
      await new Promise<void>((resolve) => {
        this.#wake = resolve;
      });
    }
  }

  #ended(cause: Error | undefined): KilnError {
    const reason = cause === undefined ? "" : `: ${messageOf(cause)}`;
    return new AgentError(`the connection to the agent ended early${reason}`, { cause });
  }
}

/** Reads the JSON object in a message. */
export function readObject(content: Buffer): Record<string, unknown> {
  let object: unknown;
  try {
    object = JSON.parse(content.toString("utf8"));
  } catch (error) {
    // The message of the cause quotes the content.
    const cause = withPrintableMessage(error);
    throw new AgentError(`invalid message from the guest agent: ${messageOf(cause)}`, { cause });
  }
  if (typeof object !== "object" || object === null || Array.isArray(object)) {
    throw new AgentError("invalid message from the guest agent");
  }
  return object as Record<string, unknown>;
}

/**
 * Replaces the control characters of a text from the guest, which must not control the terminal in
 * which a program prints an error.
 */
function printable(text: string): string {
  return text.replace(/\p{Cc}/gu, "\ufffd");
}

/** Does the same in the message of an error, and returns the error. */
export function withPrintableMessage(error: unknown): unknown {
  if (error instanceof Error) {
    const { message, stack } = error;
    error.message = printable(message);
    if (stack !== undefined) {
      error.stack = stack.replace(message, () => error.message);
    }
  }
  return error;
}

/** Returns the reason in a refusal, or undefined for any other message. */
export function refusalReason({ kind, content }: Message): unknown {
  return kind === MessageKind.Refused ? readObject(content).reason : undefined;
}

/** Returns the error for a message that ends the conversation. */
export function refusal({ kind, content }: Message): KilnError {
  if (kind !== MessageKind.Refused) {
    return new AgentError(`unexpected message of kind ${kind} from the guest agent`);
  }
  const { reason, message } = readObject(content);
  const text = `the guest agent refused the request: ${printable(String(message))}`;
  switch (reason) {
    case "not-found":
      return new GuestFileNotFoundError(text);
    case "not-permitted":
      return new GuestPermissionError(text);
    case "port-closed":
      return new PortClosedError(text);
    case "connection-reset":
      return new GuestConnectionResetError(text);
    default:
      return new AgentError(text);
  }
}
