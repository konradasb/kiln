/**
 * TCP connections to servers in a guest, through the guest agent.
 *
 * The data travels in messages, and an empty message marks the end of a direction. A lost connection
 * therefore never looks like the end of the data.
 */

import { Duplex } from "node:stream";

import { AgentTooOldError } from "./errors.js";
import {
  type AgentConnection,
  MAX_CONTENT_SIZE,
  MessageKind,
  refusal,
  refusalReason,
} from "./messages.js";

/**
 * Requests a connection to a TCP port, and returns it as a stream once the server has accepted it.
 * The caller closes the connection to the agent if this fails.
 */
export async function connectToServer(
  connection: AgentConnection,
  port: number,
): Promise<GuestConnection> {
  await connection.send(MessageKind.Request, { connect: { port } });
  const answer = await connection.receive();
  if (answer.kind === MessageKind.Connected) {
    return new GuestConnection(connection);
  }
  if (refusalReason(answer) === "invalid-request") {
    throw new AgentTooOldError(
      "the guest agent is too old: connections to a port require a newer kiln-agent",
    );
  }
  throw refusal(answer);
}

/**
 * A connection to a TCP server in a guest, from {@link Agent.connect}.
 *
 * It is a `Duplex` stream, like a `Socket`. `end()` ends the data for the server, which can still
 * respond. The stream emits `end` only if the server has sent all its data. If the connection breaks
 * before that, the stream is destroyed with an {@link AgentError}, which is a
 * {@link GuestConnectionResetError} if the server has reset it. Likewise, `destroy()` resets the
 * connection of the server unless the data has ended before.
 */
export class GuestConnection extends Duplex {
  readonly #connection: AgentConnection;
  #isReceiving = false;

  /**
   * Takes over a connection whose request the agent has accepted.
   *
   * @internal
   */
  constructor(connection: AgentConnection) {
    super({ allowHalfOpen: true });
    this.#connection = connection;
  }

  /**
   * Ends the data for the server, and destroys the stream once it is sent. `node:http` calls this
   * method of a `Socket` after a response without `keep-alive`.
   *
   * @internal
   */
  destroySoon(): void {
    this.end(() => this.destroy());
  }

  /** @internal */
  override _read(): void {
    if (this.#isReceiving) {
      return;
    }
    this.#isReceiving = true;
    this.#receive().then(
      () => {
        this.#isReceiving = false;
      },
      (error) => this.destroy(error),
    );
  }

  /** @internal */
  override _write(content: Buffer, _encoding: BufferEncoding, done: (error?: Error) => void): void {
    this.#send(content).then(() => done(), done);
  }

  /** @internal */
  override _final(done: (error?: Error) => void): void {
    this.#connection.send(MessageKind.Input, Buffer.alloc(0)).then(() => done(), done);
  }

  /** @internal */
  override _destroy(error: Error | null, done: (error: Error | null) => void): void {
    this.#connection.close();
    done(error);
  }

  /** Receives messages until the buffer of the stream is full. */
  async #receive(): Promise<void> {
    let hasRoom = true;
    while (hasRoom) {
      const message = await this.#connection.receive();
      if (message.kind !== MessageKind.Output) {
        throw refusal(message);
      }
      const isLast = message.content.length === 0;
      hasRoom = this.push(isLast ? null : message.content) && !isLast;
    }
  }

  async #send(content: Buffer): Promise<void> {
    for (let start = 0; start < content.length; start += MAX_CONTENT_SIZE) {
      const piece = content.subarray(start, start + MAX_CONTENT_SIZE);
      await this.#connection.send(MessageKind.Input, piece);
    }
  }
}
