/** The agent in a guest, which runs commands, copies files and connects to servers. */

import { setTimeout as sleep } from "node:timers/promises";

import type { RequestOptions } from "./client-options.js";
import { Command, CommandError, type CommandResult, type TerminalSize } from "./command.js";
import { onAbort } from "./connection.js";
import { copyIn, copyOut, writeFile } from "./copies.js";
import { OutputTooLargeError, PortClosedError } from "./errors.js";
import { connectToPort, type GuestVsock, vsockAt } from "./guest.js";
import { connectToServer, type GuestConnection } from "./guest-connection.js";
import { AgentConnection, MessageKind } from "./messages.js";
import { withTimeLimit } from "./time-limit.js";

const PORT = 1023;
const DEFAULT_PATIENCE_MS = 10_000;

/**
 * The default of {@link RunOptions.maxOutput}. It is large enough for the output of ordinary commands,
 * and small enough for the memory of a host that runs many of them.
 */
const DEFAULT_MAX_OUTPUT = 16 * 1024 ** 2;

/** The delay in milliseconds before another attempt to connect to a server that does not listen yet. */
const SERVER_INTERVAL_MS = 20;

/** The options of an {@link Agent}. */
export interface AgentOptions {
  /**
   * The time limit in milliseconds for the agent to start, for example in a guest that is still
   * booting. For {@link Agent.connect}, it includes the start of the server. The default is 10 s.
   */
  patienceMs?: number;
}

/** The options of {@link Agent.copyOut}. */
export interface CopyOutOptions extends RequestOptions {
  /**
   * The maximum size in bytes: the content of all files, and 4 KiB for each file, directory and link in
   * a copied directory. If the guest sends more, {@link Agent.copyOut} rejects with a
   * {@link CopyTooLargeError}. By default, the size is unlimited.
   */
  maxSize?: number;
}

/** The options of {@link Agent.writeFile}. */
export interface WriteFileOptions extends RequestOptions {
  /**
   * The permissions of the file. The default is `0o644`. The umask of the guest agent, usually
   * `0o022`, removes some of them.
   */
  mode?: number;
}

/** The options of {@link Agent.start}. */
export interface StartOptions extends RequestOptions {
  /**
   * Environment variables in addition to `PATH`, `HOME`, `USER`, `LOGNAME` and `TERM`, which
   * the agent sets.
   */
  env?: Record<string, string>;
  /** The working directory. The default is the home directory of the user. */
  cwd?: string;
  /**
   * The user in the guest: a name or an ID, optionally with a group, such as `1000:1000`. The
   * default is root.
   */
  user?: string;
  /** The size of a terminal for the command. By default it has none. */
  terminal?: TerminalSize;
  /**
   * The maximum size in bytes of the standard output and the standard error together. If the command
   * writes more, it is killed, and {@link Command.wait} rejects with an {@link OutputTooLargeError}. By
   * default, the output is unlimited.
   */
  maxOutput?: number;
}

/** The options of {@link Agent.run}. */
export interface RunOptions extends Omit<StartOptions, "terminal" | "maxOutput"> {
  /**
   * The maximum size in bytes of the standard output and the standard error together, which are kept in
   * memory. If the command writes more, it is killed, and {@link Agent.run} rejects with an
   * {@link OutputTooLargeError}, which contains the first part. The default is 16 MiB. `Infinity` means
   * no limit.
   */
  maxOutput?: number;
  /** The standard input. */
  input?: string | Uint8Array;
  /** Whether to reject with a {@link CommandError} if the command fails. */
  check?: boolean;
  /** Whether the output is text in UTF-8, the default, or a `Buffer`. */
  encoding?: "utf8" | "buffer";
}

/**
 * A client of the program `kiln-agent` in a guest, which the guest must start itself.
 *
 * The guest is not trusted. Its responses can have any content, but they are never written to a path
 * that the caller did not specify.
 */
export class Agent {
  /** The socket in `VsockSpec.socket` of the VM, or `undefined` if the agent is reached over the API. */
  readonly vsock: string | undefined;
  readonly #vsock: GuestVsock;
  readonly #patienceMs: number;

  /**
   * Creates a client for the agent of the guest with a socket in `VsockSpec.socket`. This does not
   * connect yet. For a VM on another host, use `Client.agent`.
   */
  constructor(vsock: string, options?: AgentOptions);
  /** @internal */
  constructor(vsock: GuestVsock, options?: AgentOptions);
  constructor(vsock: string | GuestVsock, options: AgentOptions = {}) {
    this.vsock = typeof vsock === "string" ? vsock : undefined;
    this.#vsock = typeof vsock === "string" ? vsockAt(vsock) : vsock;
    this.#patienceMs = options.patienceMs ?? DEFAULT_PATIENCE_MS;
  }

  /** Waits until the agent accepts connections. */
  async waitUntilReady(options: RequestOptions = {}): Promise<void> {
    (await this.#connect(options.signal)).close();
  }

  /**
   * Runs a command in the guest until it has ended, and returns its output.
   *
   * The command is a program and its arguments. The program is a path, or a name to look up in
   * `PATH`. Pipes and variables require a shell: `["sh", "-c", "ls | wc -l"]`. An abort kills the
   * command. The output is kept in memory, up to the size {@link RunOptions.maxOutput}. Use
   * {@link start} for larger output.
   */
  run(
    command: readonly string[],
    options: RunOptions & { encoding: "buffer" },
  ): Promise<CommandResult<Buffer>>;
  run(
    command: readonly string[],
    options?: RunOptions & { encoding?: "utf8" },
  ): Promise<CommandResult<string>>;
  async run(
    command: readonly string[],
    options: RunOptions = {},
  ): Promise<CommandResult<string | Buffer>> {
    const { maxOutput = DEFAULT_MAX_OUTPUT } = options;
    const running = await this.start(command, { ...options, maxOutput });
    running.stdin.end(options.input ?? "");
    const decode = (output: Buffer) =>
      options.encoding === "buffer" ? output : output.toString("utf8");
    const outputs = Promise.all([collect(running.stdout), collect(running.stderr)]);
    // After an abort, only the failure of `wait` matters.
    outputs.catch(() => {});
    try {
      const ending = await running.wait().catch(async (error) => {
        if (error instanceof OutputTooLargeError) {
          [error.stdout, error.stderr] = (await outputs).map(decode);
        }
        throw error;
      });
      const [stdout, stderr] = await outputs;
      const result = { ...ending, stdout: decode(stdout), stderr: decode(stderr) };
      if (options.check && ending.exitCode !== 0) {
        throw new CommandError(command[0] ?? "", result);
      }
      return result;
    } catch (error) {
      options.signal?.throwIfAborted();
      throw error;
    }
  }

  /**
   * Starts a command in the guest, and returns without waiting for its end.
   *
   * {@link Command.wait} rejects if the program does not exist. An abort kills the command.
   */
  async start(command: readonly string[], options: StartOptions = {}): Promise<Command> {
    const [program, ...rest] = command;
    if (program === undefined) {
      throw new TypeError("the command is empty");
    }
    const { signal, env, cwd, user, terminal, maxOutput = Number.POSITIVE_INFINITY } = options;
    const connection = await this.#connect(signal);
    const request = {
      program,
      arguments: rest.length > 0 ? rest : undefined,
      environment: env,
      directory: cwd,
      user,
      terminal,
    };
    const stopWaiting = onAbort(signal, (reason) => connection.close(reason));
    try {
      await connection.send(MessageKind.Request, { run: request });
    } catch (error) {
      connection.close();
      signal?.throwIfAborted();
      throw error;
    } finally {
      stopWaiting();
    }
    const running = new Command(connection, maxOutput);
    const stopWatching = onAbort(signal, () => void running.close());
    running.wait().then(stopWatching, stopWatching);
    return running;
  }

  /**
   * Copies a file or a directory tree into the guest.
   *
   * If `target` is an existing directory, the copy is created in it, as with `cp`. Links in a directory
   * are copied as links. After an error, a part of the copy may exist.
   */
  copyIn(source: string, target: string, options: RequestOptions = {}): Promise<void> {
    return this.#converse(options, (connection) => copyIn(connection, source, target));
  }

  /**
   * Writes a file in the guest.
   *
   * Text is written in UTF-8. An existing file is replaced. The directory must exist. After an error, a
   * part of the file may exist. To read a file, {@link run} `cat`.
   */
  writeFile(
    path: string,
    content: string | Uint8Array,
    options: WriteFileOptions = {},
  ): Promise<void> {
    const data = typeof content === "string" ? Buffer.from(content) : content;
    const { mode = 0o644 } = options;
    return this.#converse(options, (connection) => writeFile(connection, path, data, mode));
  }

  /**
   * Copies a file or a directory tree from the guest.
   *
   * If `target` is an existing directory, the copy is created in it, as with `cp`. After an error, a
   * part of the copy may exist.
   *
   * The guest determines the amount of data, up to the size {@link CopyOutOptions.maxSize}. Links in a
   * directory are copied as links, whose targets can be any path. This method itself does not follow
   * them.
   */
  copyOut(source: string, target: string, options: CopyOutOptions = {}): Promise<void> {
    const { maxSize = Number.POSITIVE_INFINITY } = options;
    return this.#converse(options, (connection) => copyOut(connection, source, target, maxSize));
  }

  /**
   * Connects to a TCP port on the loopback address of the guest, and returns a `Duplex` stream.
   *
   * The guest needs no network card, but its loopback interface must be up. This waits until the agent
   * is ready and a program listens on the port, up to the time limit {@link AgentOptions.patienceMs}. It
   * then rejects with a {@link PortClosedError}. It rejects with an {@link AgentTooOldError} if the
   * agent does not support connections. The signal does not apply to the established connection.
   *
   * ```ts
   * const connection = await agent.connect(8080);
   * const request = http.request({ createConnection: () => connection, path: "/" });
   * ```
   */
  async connect(port: number, options: RequestOptions = {}): Promise<GuestConnection> {
    const { signal } = options;
    const either = withTimeLimit(signal, this.#patienceMs);
    let closed: PortClosedError | undefined;
    while (true) {
      try {
        return await this.#connectOnce(port, either);
      } catch (error) {
        signal?.throwIfAborted();
        if (error instanceof PortClosedError) {
          closed = error;
        }
        if (either.aborted) {
          throw closed ?? either.reason;
        }
        if (!(error instanceof PortClosedError)) {
          throw error;
        }
      }
      await sleep(SERVER_INTERVAL_MS);
    }
  }

  async #connectOnce(port: number, signal: AbortSignal): Promise<GuestConnection> {
    const connection = new AgentConnection(await connectToPort(this.#vsock, PORT, signal));
    const stopWatching = onAbort(signal, (reason) => connection.close(reason));
    try {
      return await connectToServer(connection, port);
    } catch (error) {
      connection.close();
      throw error;
    } finally {
      stopWatching();
    }
  }

  async #converse(
    { signal }: RequestOptions,
    action: (connection: AgentConnection) => Promise<void>,
  ): Promise<void> {
    const connection = await this.#connect(signal);
    const stopWatching = onAbort(signal, (reason) => connection.close(reason));
    try {
      await action(connection);
    } catch (error) {
      signal?.throwIfAborted();
      throw error;
    } finally {
      stopWatching();
      connection.close();
    }
  }

  async #connect(signal: AbortSignal | undefined): Promise<AgentConnection> {
    try {
      const either = withTimeLimit(signal, this.#patienceMs);
      return new AgentConnection(await connectToPort(this.#vsock, PORT, either));
    } catch (error) {
      signal?.throwIfAborted();
      throw error;
    }
  }
}

async function collect(output: AsyncIterable<Buffer>): Promise<Buffer> {
  const pieces: Buffer[] = [];
  for await (const piece of output) {
    pieces.push(piece);
  }
  return Buffer.concat(pieces);
}
