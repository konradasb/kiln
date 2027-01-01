/**
 * Connections that carry open files.
 *
 * Node.js cannot send file descriptors over a Unix socket. The command `kiln relay` can: this starts
 * it with the open files, and it sends them with the first bytes of the request. That takes a few
 * milliseconds more than a direct connection.
 */

import { spawn } from "node:child_process";
import type { Socket } from "node:net";
import { Duplex, type Readable, Writable } from "node:stream";

import { messageOf, onAbort } from "./connection.js";
import { CreatedSocket } from "./created-socket.js";
import {
  type DiskSpec,
  ErrorCode,
  type NetworkSpec,
  type NewNetwork,
  type VhostUserSpec,
} from "./documents.js";
import {
  BackEndError,
  DiskServerError,
  InvalidResponseError,
  KilnError,
  NotConnectedError,
} from "./errors.js";

/** The number of files that fit into one request. */
export const MAX_PASSED_FILES = 253;

/** The first descriptor after the standard ones. */
const FIRST_DESCRIPTOR = 3;

const MAX_MESSAGE_SIZE = 4 << 10;

/** The maximum size of the line that describes the new networks. */
const MAX_LINE_SIZE = 1 << 20;

/** The exit code of Kiln for an invalid command line. A few errors with an error code share it. */
const INVALID_ARGUMENTS = 2;

/** An open file that goes with a request. */
export type PassedFile =
  /** An open file of this process. */
  | { descriptor: number }
  /** A connected Unix socket of this process, from which the process has read nothing yet. */
  | { socket: Socket }
  /**
   * The path of a new listening Unix socket, which the relay creates. `onListening` is called
   * while the relay still listens there.
   */
  | { listen: string; onListening: (socket: CreatedSocket) => void }
  /** A tap device, which the relay opens. It has a descriptor for each queue. */
  | { tap: string; queues: number }
  /**
   * A network card for which the relay creates a network. It has a descriptor for the device, for
   * each other queue and, unless it is a `user` network, for the owner of the packet rules.
   */
  | { network: NetworkSpec; onCreated: (network: NewNetwork) => void }
  /**
   * A disk with a disk server, to which the relay connects. It has two descriptors: the connection
   * and the directory of the socket.
   */
  | { served: DiskSpec }
  /**
   * A vhost-user device, to whose back end the relay connects. It has two descriptors: the
   * connection and the directory of the socket.
   */
  | { vhostUser: VhostUserSpec };

/** Returns the number of descriptors that these files have in a request. */
export function descriptorCount(files: readonly PassedFile[]): number {
  return files.reduce((count, file) => {
    if ("network" in file) {
      return count + (file.network.backend === "user" ? 1 : (file.network.queues ?? 1) + 1);
    }
    if ("served" in file || "vhostUser" in file) {
      return count + 2;
    }
    return count + ("tap" in file ? file.queues : 1);
  }, 0);
}

/** A running relay. */
export interface Relay {
  /** The connection. */
  stream: Duplex;
  /**
   * Ends only the direction to Kiln, which cancels the request if possible. The response still
   * arrives, unless the program is Kiln 1.0: its relay ends.
   */
  cancel(): void;
  /** Ends the relay. Returns why it failed, if it did so by itself. */
  end(): Promise<KilnError | undefined>;
}

/** Returns the numbers of the descriptors of a file that has several, one for each queue. */
export function queueDescriptors(first: number, queues: number): { fd: number }[] {
  // The number can come from the process of a VM, and must not use up the memory of this program.
  checkFileCount(first + queues);
  return Array.from({ length: queues }, (_, queue) => ({ fd: first + queue }));
}

/**
 * Fails if a request has no room for this number of files. The number can come from the process of
 * a VM, so it is checked before the files are created.
 */
export function checkFileCount(count: number): void {
  if (count > MAX_PASSED_FILES) {
    throw new RangeError(`the request has ${count} files, and at most ${MAX_PASSED_FILES} fit`);
  }
}

/**
 * Starts a relay to a socket, and waits until it has opened all files and is connected.
 *
 * The relay has received no part of the request by then. If this fails, or if the signal is aborted
 * before that, the process has therefore not received the request.
 */
export async function openRelay(
  socket: string,
  command: readonly string[],
  files: readonly PassedFile[],
  signal?: AbortSignal,
): Promise<Relay> {
  checkFileCount(descriptorCount(files));
  const descriptors: (number | Socket)[] = [];
  const passed = files.flatMap((file) => {
    if ("descriptor" in file || "socket" in file) {
      descriptors.push("socket" in file ? file.socket : file.descriptor);
      return ["--pass", `/dev/fd/${FIRST_DESCRIPTOR + descriptors.length - 1}`];
    }
    if ("listen" in file) {
      return ["--pass", `listen=${file.listen}`];
    }
    if ("network" in file) {
      return ["--pass", `network=${JSON.stringify(file.network)}`];
    }
    if ("served" in file) {
      return ["--pass", `served=${JSON.stringify(file.served)}`];
    }
    if ("vhostUser" in file) {
      return ["--pass", `vhost-user=${JSON.stringify(file.vhostUser)}`];
    }
    // A comma in the name would otherwise begin the number of queues.
    const hasNumber = file.queues > 1 || file.tap.includes(",");
    const queues = hasNumber ? `,queues=${file.queues}` : "";
    return ["--pass", `tap=${file.tap}${queues}`];
  });
  const [program = "kiln", ...leading] = command;
  const options = [`--socket=${socket}`, "--report-ready"];
  const child = spawn(program, [...leading, "relay", ...options, ...passed], {
    stdio: ["pipe", "pipe", "pipe", ...descriptors],
  });
  let startError: Error | undefined;
  const ended = new Promise<void>((resolve) => {
    child.once("close", () => resolve());
    child.on("error", (error) => {
      startError ??= error;
      resolve();
    });
  });
  let message = "";
  child.stderr?.setEncoding("utf8").on("data", (text: string) => {
    message = (message + text).slice(0, MAX_MESSAGE_SIZE);
  });
  const kill = (signal: NodeJS.Signals) => {
    // If the relay could not start, Node.js would kill the process group of this program.
    if (child.pid !== undefined) {
      child.kill(signal);
    }
  };
  const end = async () => {
    // This changes nothing if the relay has ended by itself.
    kill("SIGKILL");
    await ended;
    if (startError !== undefined) {
      return new KilnError(`cannot start ${program}: ${startError.message}`, {
        cause: startError,
      });
    }
    return child.exitCode ? relayError(program, child.exitCode, message) : undefined;
  };
  const { stdin: input, stdout: output } = child;
  if (!input || !output) {
    // Node.js creates no streams if this process has too many open files.
    throw (await end()) ?? new KilnError(`cannot start ${program}`);
  }
  const stopWatching = onAbort(signal, () => kill("SIGKILL"));
  let line: string | undefined;
  try {
    line = await readLine(output);
  } catch (error) {
    await end();
    signal?.throwIfAborted();
    throw error;
  } finally {
    stopWatching();
  }
  if (line === undefined) {
    // The relay ends by itself, and its messages contain the reason.
    await ended;
  }
  if (line === undefined || signal?.aborted) {
    const failure = await end();
    signal?.throwIfAborted();
    throw failure ?? new KilnError("the relay ended before it was ready");
  }
  try {
    reportCreated(files, line);
  } catch (error) {
    await end();
    throw error;
  }
  const stream = Duplex.from({
    readable: output,
    writable: ignoringFailures(input),
  });
  // Whoever uses the stream has a listener too. This one is for the time after that.
  stream.on("error", () => {});
  // The relay would otherwise run until the VM closes the connection.
  stream.once("close", () => kill("SIGKILL"));
  return { stream, cancel: () => kill("SIGTERM"), end };
}

/** Reports the sockets and networks that a relay has created. The line describes the networks. */
function reportCreated(files: readonly PassedFile[], line: string): void {
  const cards = files.flatMap((file) => ("network" in file ? file : []));
  const networks = parseNetworks(line, cards.length);
  for (const [index, { onCreated }] of cards.entries()) {
    onCreated(networks[index] as NewNetwork);
  }
  for (const file of files) {
    if ("listen" in file) {
      file.onListening(new CreatedSocket(file.listen));
    }
  }
}

/** Parses the description of this number of networks. */
function parseNetworks(line: string, count: number): NewNetwork[] {
  let networks: unknown;
  try {
    networks = JSON.parse(line);
  } catch (error) {
    throw new InvalidResponseError(`the networks are not JSON: ${messageOf(error)}`, {
      cause: error,
    });
  }
  const isValid =
    Array.isArray(networks) &&
    networks.length === count &&
    networks.every((network) => network !== null);
  if (!isValid) {
    throw new InvalidResponseError(`the relay did not describe ${count} networks`);
  }
  return networks as NewNetwork[];
}

/** Reads the first line of a stream. Returns nothing if the stream ends before that. */
async function readLine(input: Readable): Promise<string | undefined> {
  const pieces: Buffer[] = [];
  let size = 0;
  for await (const piece of input.iterator({ destroyOnReturn: false }) as AsyncIterable<Buffer>) {
    const end = piece.indexOf("\n");
    if (end >= 0) {
      pieces.push(piece.subarray(0, end));
      input.unshift(piece.subarray(end + 1));
      return Buffer.concat(pieces).toString();
    }
    pieces.push(piece);
    size += piece.length;
    if (size > MAX_LINE_SIZE) {
      throw new InvalidResponseError(`the first line has more than ${MAX_LINE_SIZE} bytes`);
    }
  }
  return undefined;
}

/**
 * Returns a stream that writes to the input of a relay, and ignores failures.
 *
 * A relay ends after the response, possibly before the last write of the request. Such a write fails
 * and would discard the response. If there is no response, the output of the relay ends early, and
 * its exit code tells why.
 */
function ignoringFailures(input: Writable): Writable {
  input.on("error", () => {});
  return new Writable({
    write(chunk, _encoding, done) {
      input.write(chunk, () => done());
    },
    final(done) {
      input.end(() => done());
    },
    destroy(error, done) {
      input.destroy();
      done(error);
    },
  });
}

/** Returns the error for what the relay printed. */
function relayError(program: string, exitCode: number, message: string): KilnError {
  const detail = /^error: (.*)$/m.exec(message)?.[1] ?? message.trim();
  if (exitCode === INVALID_ARGUMENTS && !message.includes("kiln explain")) {
    return new KilnError(
      `${program} refused its arguments, and must have the version of this package or a later ` +
        `one: ${detail}`,
    );
  }
  if (message.includes(ErrorCode.ProcessNotAnswering)) {
    return new NotConnectedError(detail);
  }
  if (message.includes(ErrorCode.DiskNotServed)) {
    return new DiskServerError(detail);
  }
  if (message.includes(ErrorCode.BackEndNotUsable)) {
    return new BackEndError(detail);
  }
  return new KilnError(detail);
}
