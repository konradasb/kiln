/**
 * Copies of files into and out of a guest.
 *
 * No name that a guest sends is trusted. Each directory on the way to a file is opened by itself, and
 * never through a link. A guest thus cannot send a link first, and then a file that leads through it to
 * another place.
 */

import { isUtf8 } from "node:buffer";
import { constants, type Stats } from "node:fs";
import {
  type FileHandle,
  lstat,
  mkdir,
  open,
  readdir,
  readlink,
  realpath,
  stat,
  symlink,
  unlink,
} from "node:fs/promises";
import { basename, dirname, join } from "node:path";

import { AgentError, CopyTooLargeError } from "./errors.js";
import {
  type AgentConnection,
  MAX_CONTENT_SIZE,
  type Message,
  MessageKind,
  readObject,
  refusal,
  withPrintableMessage,
} from "./messages.js";

const { O_CREAT, O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_RDONLY, O_WRONLY } = constants;

/** The permission bits, without those that give a program the rights of its owner. */
const PERMISSIONS = 0o777;

/**
 * The size that each entry in a copied directory counts towards the maximum size. It is the block size
 * of common filesystems. Without it, a guest could create an unlimited number of empty files.
 */
const ENTRY_SIZE = 4096;

/** Sends a file or directory of this host. */
export async function copyIn(
  connection: AgentConnection,
  source: string,
  target: string,
): Promise<void> {
  const name = nameOf(source);
  await sendFiles(connection, target, name, async () =>
    sendTree(connection, [], await realpath(source)),
  );
}

/** Sends the content of a file. */
export async function writeFile(
  connection: AgentConnection,
  path: string,
  content: Uint8Array,
  mode: number,
): Promise<void> {
  // Without a name, the agent refuses a path that is a directory.
  await sendFiles(connection, path, "", async () => {
    const entry = { path: [], mode: mode & PERMISSIONS, kind: "file" };
    await connection.send(MessageKind.Entry, entry);
    for (let start = 0; start < content.length; start += MAX_CONTENT_SIZE) {
      const part = content.subarray(start, start + MAX_CONTENT_SIZE);
      await connection.send(MessageKind.Input, Buffer.from(part));
    }
  });
}

/** Sends files to a path in the guest. `name` is that of the copy in an existing directory. */
async function sendFiles(
  connection: AgentConnection,
  target: string,
  name: string,
  send: () => Promise<void>,
): Promise<void> {
  // The agent may refuse the copy before all of it was sent.
  const answer = connection.receive();
  answer.catch(() => {});
  let broken: AgentError | undefined;
  try {
    await connection.send(MessageKind.Request, { write_files: { path: target, name } });
    await send();
    await connection.send(MessageKind.Input, Buffer.alloc(0));
  } catch (error) {
    if (!(error instanceof AgentError)) {
      throw error;
    }
    // The connection has ended, and the agent has most likely sent the reason.
    broken = error;
  }
  expectEnd(await answer);
  if (broken !== undefined) {
    throw broken;
  }
}

/** Receives a file or directory of the guest. */
export async function copyOut(
  connection: AgentConnection,
  source: string,
  target: string,
  maxSize: number,
): Promise<void> {
  const name = nameOf(source);
  const destination = await Destination.open(target, name, maxSize);
  try {
    await connection.send(MessageKind.Request, { read_files: { path: source } });
    while (true) {
      const message = await connection.receive();
      if (message.kind === MessageKind.Entry) {
        await destination.add(readObject(message.content));
      } else if (message.kind === MessageKind.Output) {
        await destination.write(message.content);
      } else {
        expectEnd(message);
        destination.finish();
        return;
      }
    }
  } catch (error) {
    // Errors of the file system contain the names that the guest has sent.
    throw withPrintableMessage(error);
  } finally {
    await destination.close();
  }
}

function expectEnd(message: Message): void {
  if (message.kind !== MessageKind.Ended) {
    throw refusal(message);
  }
}

/** Returns the last name of a path, which must be valid for a copy. */
function nameOf(path: string): string {
  const name = basename(withoutEnding(path));
  if (!isName(name)) {
    throw new TypeError(`${JSON.stringify(path)} does not end with a valid name for a copy`);
  }
  return name;
}

/** Removes a final `/` or `/.` from a path. */
function withoutEnding(path: string): string {
  return path.replace(/(?<=[^/])(\/\.?)+$/, "");
}

/** Says whether a value is the name of an entry in a directory, which leads nowhere else. */
function isName(name: unknown): name is string {
  return typeof name === "string" && !["", ".", ".."].includes(name) && !/[/\0]/.test(name);
}

/** Sends a file, or a directory and then its content. `names` lead to it from the root. */
async function sendTree(
  connection: AgentConnection,
  names: readonly string[],
  path: string,
): Promise<void> {
  const status = await lstat(path);
  const entry = { path: names, mode: status.mode & PERMISSIONS };
  if (status.isDirectory()) {
    await connection.send(MessageKind.Entry, { ...entry, kind: "directory" });
    const children = await readdir(path, { encoding: "buffer" });
    const notText = children.find((child) => !isUtf8(child));
    if (notText !== undefined) {
      throw new TypeError(`the name of ${join(path, notText.toString())} is not valid UTF-8`);
    }
    for (const child of children.map(String).sort()) {
      await sendTree(connection, [...names, child], join(path, child));
    }
  } else if (status.isSymbolicLink()) {
    const target = await readlink(path, { encoding: "buffer" });
    if (!isUtf8(target)) {
      // A message contains only Unicode, so the copy would lead to another place.
      throw new TypeError(`the target of ${path} is not valid UTF-8`);
    }
    await connection.send(MessageKind.Entry, { ...entry, kind: "link", target: `${target}` });
  } else if (status.isFile()) {
    await sendFile(connection, entry, path);
  } else {
    throw new TypeError(`${path} is neither a file, a directory nor a link`);
  }
}

async function sendFile(connection: AgentConnection, entry: object, path: string): Promise<void> {
  // The guest does not create a file for one that cannot be opened.
  const file = await open(path);
  try {
    await connection.send(MessageKind.Entry, { ...entry, kind: "file" });
    const buffer = Buffer.alloc(MAX_CONTENT_SIZE);
    while (true) {
      const { bytesRead } = await file.read(buffer);
      if (bytesRead === 0) {
        return;
      }
      await connection.send(MessageKind.Input, buffer.subarray(0, bytesRead));
    }
  } finally {
    await file.close();
  }
}

/** An open directory. On Linux its entries are reached through its descriptor. */
class OpenDirectory {
  readonly #handle: FileHandle;
  readonly #path: string;

  private constructor(handle: FileHandle, path: string) {
    this.#handle = handle;
    this.#path = process.platform === "linux" ? `/proc/self/fd/${handle.fd}` : path;
  }

  /** Opens a directory, also through links. */
  static async open(path: string): Promise<OpenDirectory> {
    return new OpenDirectory(await open(path, O_RDONLY | O_DIRECTORY), path);
  }

  /** Opens a directory in this one, unless it is a link. */
  async enter(name: string): Promise<OpenDirectory> {
    const path = this.entry(name);
    return new OpenDirectory(await open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW), path);
  }

  /** Returns the path of an entry. It is valid while this directory is open. */
  entry(name: string): string {
    return join(this.#path, name);
  }

  async close(): Promise<void> {
    await this.#handle.close();
  }
}

/** Creates the files that a guest sends. */
class Destination {
  readonly #parent: OpenDirectory;
  readonly #name: string;
  readonly #maxSize: number;
  #size = 0;
  #file: FileHandle | undefined;
  #hasStarted = false;

  private constructor(parent: OpenDirectory, name: string, maxSize: number) {
    this.#parent = parent;
    this.#name = name;
    this.#maxSize = maxSize;
  }

  /** Opens the directory that a copy goes into. `name` applies if the target is a directory. */
  static async open(target: string, name: string, maxSize: number): Promise<Destination> {
    if (await isDirectory(target)) {
      return new Destination(await OpenDirectory.open(target), name, maxSize);
    }
    const parent = await OpenDirectory.open(dirname(withoutEnding(target)));
    return new Destination(parent, nameOf(target), maxSize);
  }

  async close(): Promise<void> {
    try {
      await this.#closeFile();
    } finally {
      await this.#parent.close();
    }
  }

  /** Checks that the guest has sent a file. */
  finish(): void {
    if (!this.#hasStarted) {
      throw new AgentError("the guest agent sent no file");
    }
  }

  /** Writes the next bytes of the last file. */
  async write(content: Buffer): Promise<void> {
    if (this.#file === undefined) {
      throw new AgentError("the guest agent sent content without a file");
    }
    this.#count(content.length);
    await this.#file.writeFile(content);
  }

  /**
   * Creates the next file, directory or link.
   *
   * An existing file or link is replaced. An existing directory keeps its other entries.
   */
  async add({ path: names, mode, kind, target }: Record<string, unknown>): Promise<void> {
    await this.#closeFile();
    if (!Array.isArray(names) || !names.every(isName) || !Number.isInteger(mode)) {
      const text = String(JSON.stringify(names)).slice(0, 80);
      throw new AgentError(`the guest agent sent the invalid file name ${text}`);
    }
    if (names.length > 0) {
      this.#count(ENTRY_SIZE);
    }
    const directories: string[] = [this.#name, ...names];
    const name = directories.pop() as string;
    let parent = this.#parent;
    // The guest determines the depth, so only one of these directories stays open.
    const leave = async (directory: OpenDirectory) => {
      if (directory !== this.#parent) {
        await directory.close();
      }
    };
    try {
      for (const directory of directories) {
        const above = parent;
        parent = await above.enter(directory);
        await leave(above);
      }
      if (kind === "link" && names.length === 0) {
        // The next copy to the same path would follow the link.
        throw new AgentError("the guest agent sent a link in place of the copy");
      }
      await this.#create(parent, name, { mode: (mode as number) & PERMISSIONS, kind, target });
      this.#hasStarted = true;
    } finally {
      await leave(parent);
    }
  }

  async #create(
    parent: OpenDirectory,
    name: string,
    { mode, kind, target }: { mode: number; kind: unknown; target: unknown },
  ): Promise<void> {
    const path = parent.entry(name);
    if (kind === "directory") {
      await createDirectory(parent, name, mode);
    } else if (kind === "file") {
      await removeEntry(path);
      this.#file = await open(path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, mode);
    } else if (kind === "link" && typeof target === "string" && !target.includes("\0")) {
      await removeEntry(path);
      await symlink(target, path);
    } else {
      const type = String(JSON.stringify(kind)).slice(0, 80);
      throw new AgentError(`the guest agent sent an invalid file of the type ${type}`);
    }
  }

  /** Adds data of the guest to the size of the copy. */
  #count(size: number): void {
    this.#size += size;
    if (this.#size > this.#maxSize) {
      const limit = `the maximum of ${this.#maxSize} bytes for a copy`;
      throw new CopyTooLargeError(`the guest sent more than ${limit}`);
    }
  }

  async #closeFile(): Promise<void> {
    const file = this.#file;
    this.#file = undefined;
    await file?.close();
  }
}

async function createDirectory(parent: OpenDirectory, name: string, mode: number): Promise<void> {
  try {
    // The owner must be able to add the content.
    await mkdir(parent.entry(name), { mode: mode | 0o700 });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") {
      throw error;
    }
    // This fails unless it is a directory.
    await (await parent.enter(name)).close();
  }
}

/**
 * Removes a file or link that is replaced.
 *
 * Its other names keep their content, and nothing is written to a device or a pipe.
 */
async function removeEntry(path: string): Promise<void> {
  try {
    await unlink(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
      throw error;
    }
  }
}

async function isDirectory(path: string): Promise<boolean> {
  try {
    const status: Stats = await stat(path);
    return status.isDirectory();
  } catch {
    return false;
  }
}
