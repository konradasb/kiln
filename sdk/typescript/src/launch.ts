/** Starts Kiln processes. */

import { type ChildProcess, spawn } from "node:child_process";
import { once } from "node:events";
import { type FileHandle, mkdtemp, open, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { Client } from "./client.js";
import type { ClientOptions } from "./client-options.js";
import { connectOnce } from "./connection.js";
import { LaunchError } from "./errors.js";
import { type Jail, jailArguments, pathInJail } from "./jail.js";

const INTERVAL_MS = 1;
const DEFAULT_PATIENCE_MS = 10_000;
const MAX_LAST_WORDS = 4 << 10;

/** The maximum length of the path of a Unix socket, in bytes. */
const MAX_SOCKET_PATH = process.platform === "darwin" ? 103 : 107;

/**
 * How long a killed process may take to release its socket. The kernel closes the files of such a
 * process one after another, so Kiln waits for the same time.
 */
const RELEASE_PATIENCE_MS = 500;

/**
 * The interval between two checks whether the socket was released. Each one is a connection that a
 * running process has to accept.
 */
const RELEASE_INTERVAL_MS = 20;

/** The options of {@link launch} and {@link launchInJail}. */
export interface LaunchOptions extends ClientOptions {
  /** How long the start may take, in milliseconds. The default is 10 s, and a few ms are normal. */
  patienceMs?: number;
  /** The working directory of the process. */
  cwd?: string;
  /** The environment of the process. By default it is that of this process. */
  env?: NodeJS.ProcessEnv;
  /**
   * Whether the process has a session of its own, as with `spawn` in `node:child_process`. Ctrl-C in the
   * terminal of this program then does not end the VM. The default is `false`.
   */
  detached?: boolean;
  /** The user of the process, by number. */
  uid?: number;
  /** The group of the process, by number. */
  gid?: number;
  /** The standard output, by descriptor. It receives the console output of the guest by default. */
  stdout?: number | "inherit" | "ignore";
  /** The standard error, by descriptor. By default a {@link LaunchError} contains it. */
  stderr?: number | "inherit" | "ignore";
}

/**
 * A Kiln process that this program has started, together with a client for its API.
 *
 * {@link kill} kills the process and its VM, as does `await using` at the end of the scope. Otherwise
 * the process ends when its VM is deleted, and survives the end of this program.
 */
export class Process extends Client {
  /** The process itself. It does not keep this program running. */
  readonly process: ChildProcess;

  /** Creates the client for a process that serves an API socket. */
  constructor(socket: string, process: ChildProcess, options?: ClientOptions) {
    super(socket, options);
    this.process = process;
  }

  /** The path of the socket. */
  override get socket(): string {
    return super.socket as string;
  }

  /** Kills the process together with its VM. */
  async kill(): Promise<void> {
    await end(this.process);
  }

  /** Kills the process, like {@link kill}. */
  async [Symbol.asyncDispose](): Promise<void> {
    await this.kill();
  }
}

/**
 * Starts a Kiln process with an API socket, and waits until it accepts connections.
 *
 * If another process listens on the socket, this waits for up to 500 ms, because a killed process can
 * release its socket late. Then it throws a {@link LaunchError}.
 *
 * ```ts
 * await using vmm = await launch("/run/web.sock");
 * ```
 */
export function launch(socket: string, options: LaunchOptions = {}): Promise<Process> {
  return start(["serve", `--socket=${socket}`], socket, options);
}

/**
 * Starts a Kiln process in a jail, and waits until its API is available.
 *
 * This requires root privileges, which the process drops before it serves the API.
 */
export function launchInJail(jail: Jail, options: LaunchOptions = {}): Promise<Process> {
  return start(jailArguments(jail), pathInJail(jail, jail.socket ?? "/run/api.sock"), options);
}

async function start(
  commandArguments: readonly string[],
  socket: string,
  options: LaunchOptions,
): Promise<Process> {
  // A jail makes the path longer than it is for Kiln, which would then serve without clients.
  const size = Buffer.byteLength(socket);
  if (size > MAX_SOCKET_PATH) {
    throw new LaunchError(
      `the socket path of ${size} bytes exceeds the limit of ${MAX_SOCKET_PATH}: ${socket}`,
    );
  }
  // The existing process would be mistaken for the new process.
  await untilItIsFree(socket);
  const [program = "kiln", ...leading] = options.command ?? ["kiln"];
  // A pipe would break when this program ends before Kiln does.
  const messages = await openUnnamedFile();
  try {
    const process = spawn(program, [...leading, ...commandArguments], {
      cwd: options.cwd,
      env: options.env,
      detached: options.detached,
      uid: options.uid,
      gid: options.gid,
      stdio: ["inherit", options.stdout ?? "inherit", options.stderr ?? messages.fd],
    });
    try {
      await untilItServes(process, socket, options.patienceMs ?? DEFAULT_PATIENCE_MS);
    } catch (error) {
      await end(process);
      const reason = error instanceof Error ? error.message : String(error);
      const message = `${program} did not start: ${reason}${await lastWords(messages)}`;
      throw new LaunchError(message, { cause: error });
    }
    process.unref();
    return new Process(socket, process, options);
  } finally {
    await messages.close();
  }
}

/** Waits until no process listens on a socket, for a limited time. */
async function untilItIsFree(socket: string): Promise<void> {
  const deadline = performance.now() + RELEASE_PATIENCE_MS;
  while (await serves(socket)) {
    if (performance.now() >= deadline) {
      throw new LaunchError(`another process already listens on ${socket}`);
    }
    await sleep(RELEASE_INTERVAL_MS);
  }
}

/** Waits until a process listens on a socket. */
async function untilItServes(
  process: ChildProcess,
  socket: string,
  patienceMs: number,
): Promise<void> {
  let failure: Error | undefined;
  process.once("error", (error) => {
    failure = error;
  });
  const deadline = performance.now() + patienceMs;
  while (!(await serves(socket))) {
    if (failure !== undefined) {
      throw failure;
    }
    if (process.exitCode !== null || process.signalCode !== null) {
      throw new Error(`the process ended with ${process.exitCode ?? process.signalCode}`);
    }
    if (performance.now() > deadline) {
      throw new Error(`no response within ${patienceMs} ms`);
    }
    await sleep(INTERVAL_MS);
  }
}

/** Returns whether a process listens on a socket. A killed process leaves its socket behind. */
async function serves(socket: string): Promise<boolean> {
  try {
    (await connectOnce(socket)).destroy();
    return true;
  } catch (error) {
    // Only a process that listens has an accept queue, which is full.
    return (error as NodeJS.ErrnoException).code === "EAGAIN";
  }
}

/** Kills a process, and waits until it has ended. */
async function end(process: ChildProcess): Promise<void> {
  if (process.pid === undefined || process.exitCode !== null || process.signalCode !== null) {
    return;
  }
  const exit = once(process, "exit");
  // Nothing else may keep this program running until then.
  process.ref();
  process.kill("SIGKILL");
  await exit;
}

async function openUnnamedFile(): Promise<FileHandle> {
  const directory = await mkdtemp(join(tmpdir(), "kiln-"));
  try {
    return await open(join(directory, "stderr"), "wx+", 0o600);
  } finally {
    await rm(directory, { recursive: true });
  }
}

async function lastWords(messages: FileHandle): Promise<string> {
  const { buffer, bytesRead } = await messages.read(Buffer.alloc(MAX_LAST_WORDS), { position: 0 });
  const text = buffer.toString("utf8", 0, bytesRead).trim();
  return text === "" ? "" : `: ${text}`;
}
