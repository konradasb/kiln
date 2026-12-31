/** Commands that run in a guest. */

import { Readable, Writable } from "node:stream";

import { AgentError, KilnError, OutputTooLargeError } from "./errors.js";
import { linuxSignal } from "./linux-signals.js";
import {
  type AgentConnection,
  MAX_CONTENT_SIZE,
  MessageKind,
  readObject,
  refusal,
} from "./messages.js";

/** The size of a terminal, in characters. */
export interface TerminalSize {
  /** The number of lines. */
  rows: number;
  /** The number of characters in a line. */
  columns: number;
}

/** How a command ended. One of the two is a number. */
export interface CommandEnding {
  /** The exit code, unless a signal ended the command. */
  exitCode: number | null;
  /** The number in Linux of the signal that ended the command, if one did. */
  signal: number | null;
}

/** The result of a command that has ended. */
export interface CommandResult<Output> extends CommandEnding {
  /** All of its standard output. */
  stdout: Output;
  /** All of its standard error. */
  stderr: Output;
}

/** A command failed, and {@link RunOptions.check} was set. */
export class CommandError extends KilnError {
  /** The result of the command. */
  readonly result: CommandResult<string | Buffer>;

  /** Makes the error for a result. */
  constructor(program: string, result: CommandResult<string | Buffer>) {
    const { exitCode, signal } = result;
    super(`${program} ${signal === null ? `failed with ${exitCode}` : `got signal ${signal}`}`);
    this.result = result;
  }
}

/**
 * A command that {@link Agent.start} started.
 *
 * Read or `resume()` both outputs: like a program with a full pipe, the command waits while its output
 * is not read. `await using` ends the command at the end of the block.
 */
export class Command {
  /** The standard input. The command sees its end after `stdin.end()` or `stdin.destroy()`. */
  readonly stdin: Writable;
  /** The standard output. With a terminal it includes the standard error. */
  readonly stdout: Readable;
  /** The standard error. */
  readonly stderr: Readable;
  readonly #connection: AgentConnection;
  readonly #maxOutput: number;
  readonly #ending: Promise<CommandEnding>;

  /**
   * Takes over a connection whose request was sent.
   *
   * @internal
   */
  constructor(connection: AgentConnection, maxOutput: number) {
    this.#connection = connection;
    this.#maxOutput = maxOutput;
    const waiting: { stdout?: () => void; stderr?: () => void } = {};
    this.stdout = new Readable({ read: () => waiting.stdout?.() });
    this.stderr = new Readable({ read: () => waiting.stderr?.() });
    // The rest of an output that the caller has closed is dropped.
    this.stdout.on("close", () => waiting.stdout?.());
    this.stderr.on("close", () => waiting.stderr?.());
    let hasEnded = false;
    const endInput = () => {
      hasEnded = true;
      return connection.send(MessageKind.Input, Buffer.alloc(0));
    };
    this.stdin = new Writable({
      write: (content: Buffer, _encoding, done) => {
        this.#sendInput(content).then(() => done(), done);
      },
      final: (done) => {
        endInput().then(() => done(), done);
      },
      // A program sees the end of a pipe too if the process that writes to it fails.
      destroy: (error, done) => {
        if (!hasEnded) {
          endInput().catch(() => {});
        }
        done(error);
      },
    });
    // Input fails once the command has ended, and `wait` returns how.
    this.stdin.on("error", () => {});
    const pass = (name: "stdout" | "stderr", content: Buffer) =>
      new Promise<void>((resolve) => {
        const stream = this[name];
        if (stream.destroyed || stream.push(content)) {
          resolve();
          return;
        }
        waiting[name] = resolve;
      });
    this.#ending = this.#receive(pass).finally(() => {
      connection.close();
      this.stdin.destroy();
      this.stdout.push(null);
      this.stderr.push(null);
    });
    // A caller that never waits is not interested in the failure.
    this.#ending.catch(() => {});
  }

  /** Waits until the command has ended and its output was read. */
  wait(): Promise<CommandEnding> {
    return this.#ending;
  }

  /**
   * Sends the command a signal, `SIGTERM` by default. This does nothing if it has ended. While the
   * command does not read its input, the signal waits behind this input.
   *
   * A number is that of Linux, which can differ from the one on this host. The promise is rejected
   * with a `RangeError` for 0 and for real-time signals.
   */
  async kill(signal: NodeJS.Signals | number = "SIGTERM"): Promise<void> {
    await this.#control({ signal: linuxSignal(signal) });
  }

  /** Changes the size of the terminal. */
  async resize({ rows, columns }: TerminalSize): Promise<void> {
    await this.#control({ resize: { rows, columns } });
  }

  /** Ends the command at once, with all of its processes. {@link wait} then rejects. */
  async close(): Promise<void> {
    // The agent ends the command when the connection ends.
    this.#connection.close();
    this.stdout.destroy();
    this.stderr.destroy();
    await this.#ending.catch(() => {});
  }

  /** Ends the command at once, like {@link close}. */
  async [Symbol.asyncDispose](): Promise<void> {
    await this.close();
  }

  async #control(control: object): Promise<void> {
    // This fails only if the command has ended.
    await this.#connection.send(MessageKind.Control, control).catch(() => {});
  }

  async #sendInput(content: Buffer): Promise<void> {
    for (let start = 0; start < content.length; start += MAX_CONTENT_SIZE) {
      const piece = content.subarray(start, start + MAX_CONTENT_SIZE);
      await this.#connection.send(MessageKind.Input, piece);
    }
  }

  /** Passes the output on until the command has ended. */
  async #receive(
    pass: (name: "stdout" | "stderr", content: Buffer) => Promise<void>,
  ): Promise<CommandEnding> {
    let remaining = this.#maxOutput;
    const passPermitted = async (name: "stdout" | "stderr", content: Buffer) => {
      const permitted = content.subarray(0, remaining);
      remaining -= permitted.length;
      if (permitted.length > 0) {
        await pass(name, permitted);
      }
      if (permitted.length < content.length) {
        const limit = `the maximum of ${this.#maxOutput} bytes`;
        throw new OutputTooLargeError(`the command wrote more than ${limit}`);
      }
    };
    while (true) {
      const message = await this.#connection.receive();
      switch (message.kind) {
        case MessageKind.Output:
          await passPermitted("stdout", message.content);
          break;
        case MessageKind.ErrorOutput:
          await passPermitted("stderr", message.content);
          break;
        case MessageKind.Ended:
          return endingOf(readObject(message.content));
        default:
          throw refusal(message);
      }
    }
  }
}

function endingOf({ exited, signalled }: Record<string, unknown>): CommandEnding {
  if (Number.isInteger(exited)) {
    return { exitCode: exited as number, signal: null };
  }
  if (Number.isInteger(signalled)) {
    return { exitCode: null, signal: signalled as number };
  }
  throw new AgentError("the guest agent sent an invalid result of the command");
}
