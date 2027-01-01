/** Starts Kiln processes. */

import { type ChildProcess, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { type FileHandle, mkdtemp, open, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { Client } from "./client.js";
import type { ClientOptions } from "./client-options.js";
import { connectOnce } from "./connection.js";
import { ConnectionLostError, LaunchError, NotConnectedError } from "./errors.js";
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

/** The time limit for the answer of a process that listens on the socket. */
const ANSWER_PATIENCE_MS = 1000;

/**
 * The time limit for the end of a process after SIGTERM. Kiln reacts only after its wait for a socket
 * in use.
 */
const END_PATIENCE_MS = 1000;

/** The exit code of Kiln for an invalid command line. */
const INVALID_ARGUMENTS = 2;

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
  readonly #launchId: string | undefined;

  /**
   * Creates the client for a process that serves an API socket. The process reports the launch ID.
   */
  constructor(socket: string, process: ChildProcess, options?: ClientOptions, launchId?: string) {
    super(socket, options);
    this.process = process;
    this.#launchId = launchId;
  }

  /** The path of the socket. */
  override get socket(): string {
    return super.socket as string;
  }

  /**
   * Kills the process together with its VM, and waits until the process has ended.
   *
   * The `command` of the launch can be a wrapper that runs Kiln in another process, such as `sudo`
   * or a shell script, and that does not pass SIGKILL on. This method then deletes the VM over the
   * API, and kills the wrapper if it has not ended after 1 s. A process of Kiln that has no VM yet
   * only ends if the wrapper passes SIGTERM on.
   */
  async kill(): Promise<void> {
    const client = new Client(this.socket, { timeoutMs: ANSWER_PATIENCE_MS });
    try {
      const [vm] = await client.vms();
      // Another program can have taken the socket, and its VM must not be deleted.
      const isBehind =
        this.#launchId !== undefined &&
        vm?.process.id !== this.process.pid &&
        (await client.version()).launch_id === this.#launchId;
      if (isBehind && vm) {
        await client.delete(vm.name);
        await endsInTime(this.process);
      } else if (isBehind) {
        await endGracefully(this.process);
      }
    } catch (error) {
      // Without a connection, the process has ended.
      if (!(error instanceof NotConnectedError || error instanceof ConnectionLostError)) {
        await endGracefully(this.process);
      }
    }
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
 * The program must have the version of this package or a later one.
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
  await untilItIsFree(socket);
  const [program = "kiln", ...leading] = options.command ?? ["kiln"];
  // Another process can take the socket in the meantime. The process reports this ID, which a wrapper
  // such as sudo passes on, unlike open files and environment variables.
  const launchId = randomBytes(8).toString("hex");
  // A pipe would break when this program ends before Kiln does.
  const messages = await openUnnamedFile();
  try {
    const allArguments = [...leading, ...commandArguments, `--launch-id=${launchId}`];
    const process = spawn(program, allArguments, {
      cwd: options.cwd,
      env: options.env,
      detached: options.detached,
      uid: options.uid,
      gid: options.gid,
      stdio: ["inherit", options.stdout ?? "inherit", options.stderr ?? messages.fd],
    });
    try {
      const patienceMs = options.patienceMs ?? DEFAULT_PATIENCE_MS;
      await untilItServes(process, socket, launchId, patienceMs);
    } catch (error) {
      await endGracefully(process);
      const reason = error instanceof Error ? error.message : String(error);
      const message = `${program} did not start: ${reason}${await lastWords(messages)}`;
      throw new LaunchError(message, { cause: error });
    }
    process.unref();
    return new Process(socket, process, options, launchId);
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

/** Waits until the process, which has the launch ID, serves at a socket. */
async function untilItServes(
  process: ChildProcess,
  socket: string,
  launchId: string,
  patienceMs: number,
): Promise<void> {
  let failure: Error | undefined;
  process.once("error", (error) => {
    failure = error;
  });
  const deadline = performance.now() + patienceMs;
  let isTaken = false;
  while (true) {
    const served = await servedLaunch(socket, deadline);
    if (served === launchId) {
      return;
    }
    // The process waits for a socket in use for a short time, and then ends.
    isTaken ||= served !== undefined;
    if (failure !== undefined) {
      throw failure;
    }
    if (process.exitCode !== null || process.signalCode !== null) {
      if (isTaken) {
        throw new Error(`another process already listens on ${socket}`);
      }
      const advice =
        process.exitCode === INVALID_ARGUMENTS
          ? ", because it refused its arguments. The program must have the version of this package " +
            "or a later one"
          : "";
      throw new Error(`the process ended with ${process.exitCode ?? process.signalCode}${advice}`);
    }
    if (performance.now() > deadline) {
      throw new Error(`no response within ${patienceMs} ms`);
    }
    await sleep(isTaken ? RELEASE_INTERVAL_MS : INTERVAL_MS);
  }
}

/**
 * Returns the launch ID of the process that serves at a socket, or nothing if there is no process.
 * The ID is empty if the process reports none or does not answer in time.
 */
async function servedLaunch(socket: string, deadline: number): Promise<string | undefined> {
  const left = Math.max(1, Math.ceil(deadline - performance.now()));
  const client = new Client(socket, { timeoutMs: Math.min(left, ANSWER_PATIENCE_MS) });
  try {
    return (await client.version()).launch_id ?? "";
  } catch (error) {
    // A process that ends closes its connections.
    const isGone = error instanceof NotConnectedError || error instanceof ConnectionLostError;
    return isGone ? undefined : "";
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

/**
 * Ends a process without a VM. A wrapper such as sudo passes SIGTERM on to Kiln, which then
 * removes its socket.
 */
async function endGracefully(process: ChildProcess): Promise<void> {
  // Without a process ID, Node.js would send the signal to the process group of this program.
  if (process.pid !== undefined) {
    process.kill("SIGTERM");
    await endsInTime(process);
  }
  await end(process);
}

/** Waits until a process has ended, for a limited time. */
async function endsInTime(process: ChildProcess): Promise<void> {
  const deadline = performance.now() + END_PATIENCE_MS;
  while (process.exitCode === null && process.signalCode === null && performance.now() < deadline) {
    await sleep(INTERVAL_MS);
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
