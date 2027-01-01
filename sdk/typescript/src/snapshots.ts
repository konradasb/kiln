/** The files of a snapshot. The process of a VM can open none, so this package does. */

import { type FileHandle, lstat, mkdir, open, rename, rm, rmdir, unlink } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";

import type { CreateSnapshot, Vm } from "./documents.js";
import { InvalidResponseError, KilnError } from "./errors.js";
import type { PassedFile } from "./relay.js";

const MAX_LINE_SIZE = 1 << 20;

/** The maximum length of the ID of a saved disk, in bytes. */
const MAX_ID_SIZE = 200;

/** Returns the IDs of the disks whose content belongs to a snapshot. */
export function disksToSave(vm: Vm, withDisks: boolean): string[] {
  const disks = (vm.spec.disks ?? []).filter(
    (disk) => disk.temporary_overlay || (withDisks && disk.overlay),
  );
  return disks.map(({ id }) => {
    if (!isUsableId(id)) {
      throw new InvalidResponseError(`a disk has the ID ${JSON.stringify(id)}`);
    }
    return id;
  });
}

/**
 * Returns whether a disk ID can be a part of a file name. It comes from the process of the VM, which
 * may be under the control of the guest, or from a stream.
 */
export function isUsableId(id: string | null | undefined): id is string {
  return !!id && Buffer.byteLength(id) <= MAX_ID_SIZE && !/[/\0]/.test(id);
}

/** A new directory with empty files for a snapshot. */
export class NewSnapshot {
  /** The document that names the files. */
  readonly request: CreateSnapshot = {};
  readonly #directory: string;
  readonly #files: { path: string; handle: FileHandle }[] = [];

  private constructor(directory: string) {
    this.#directory = directory;
  }

  /** Creates the directory, which must not exist, and its files. */
  static async create(
    directory: string,
    disks: readonly string[],
    parent: string | undefined,
  ): Promise<NewSnapshot> {
    const snapshot = new NewSnapshot(resolve(directory));
    await mkdir(snapshot.#directory, { mode: 0o700 });
    try {
      await snapshot.#createFiles(disks, parent);
    } catch (error) {
      await snapshot.remove();
      throw error;
    }
    return snapshot;
  }

  /** The open files, in the order in which the document refers to them. */
  get files(): PassedFile[] {
    return this.#files.map(({ handle }) => ({ descriptor: handle.fd }));
  }

  /** Sets the size of a file. New content is zeros. */
  async resize(name: string, size: number): Promise<void> {
    await this.#handle(name).truncate(size);
  }

  /** Writes all of the data to a file. */
  async write(name: string, position: number, data: Buffer): Promise<void> {
    const handle = this.#handle(name);
    let written = 0;
    while (written < data.length) {
      const { bytesWritten } = await handle.write(data, written, undefined, position + written);
      written += bytesWritten;
    }
  }

  /** Returns once the content of the files is on the disk. */
  async sync(): Promise<void> {
    for (const { handle } of this.#files) {
      await handle.sync();
    }
  }

  /** Closes the files, and leaves them where they are. */
  async close(): Promise<void> {
    for (const { handle } of this.#files) {
      await handle.close();
    }
  }

  /** Closes and removes the files. */
  async remove(): Promise<void> {
    await this.close();
    for (const { path } of this.#files) {
      await rm(path, { force: true });
    }
    await rmdir(this.#directory);
  }

  #handle(name: string): FileHandle {
    const path = join(this.#directory, name);
    const file = this.#files.find((candidate) => candidate.path === path);
    if (file === undefined) {
      throw new KilnError(`the snapshot has no file ${name}`);
    }
    return file.handle;
  }

  async #createFiles(disks: readonly string[], parent: string | undefined): Promise<void> {
    this.request.state = await this.#createFile("state");
    this.request.memory = await this.#createFile("memory");
    if (parent !== undefined) {
      this.request.incremental = { parent, changed_pages: await this.#createFile("changed-pages") };
    }
    const entries: [string, { fd: number }][] = [];
    for (const disk of disks) {
      entries.push([disk, await this.#createFile(`disk-${disk}`)]);
    }
    this.request.disks = Object.fromEntries(entries);
    // This takes some milliseconds. The VM still runs, as the snapshot has not been requested yet.
    await syncDirectory(this.#directory);
    await syncDirectory(dirname(this.#directory));
  }

  async #createFile(name: string): Promise<{ fd: number }> {
    const path = join(this.#directory, name);
    this.#files.push({ path, handle: await open(path, "wx", 0o600) });
    return { fd: this.#files.length - 1 };
  }
}

/** Has a function write the working set of a snapshot. The file appears once it is complete. */
export async function withNewWorkingSet<T>(
  directory: string,
  write: (file: PassedFile) => Promise<T>,
): Promise<T> {
  const path = join(directory, "working-set");
  const unfinished = `${path}.unfinished`;
  // An interrupted attempt leaves its file behind. This attempt needs a new one, because the name can
  // also be a link.
  await rm(unfinished, { force: true });
  const file = await open(unfinished, "wx", 0o600);
  try {
    const result = await write({ descriptor: file.fd });
    await file.sync();
    if (!(await isAt(unfinished, file))) {
      throw new KilnError(`another program records a working set in ${directory}`);
    }
    await rename(unfinished, path);
    return result;
  } catch (error) {
    if (await isAt(unfinished, file)) {
      await unlink(unfinished);
    }
    throw error;
  } finally {
    await file.close();
  }
}

/** Returns whether a path still leads to an open file, and not to that of another program. */
async function isAt(path: string, file: FileHandle): Promise<boolean> {
  const own = await file.stat({ bigint: true });
  const present = await lstat(path, { bigint: true }).catch(() => undefined);
  return present?.dev === own.dev && present.ino === own.ino;
}

/** Returns the ID in the first line of a snapshot's state, which has the same form in every format. */
export async function readSnapshotId(directory: string): Promise<string> {
  const path = join(directory, "state");
  const file = await open(path);
  try {
    const content = file.createReadStream({ end: MAX_LINE_SIZE, autoClose: false });
    for await (const line of createInterface({ input: content })) {
      const header = JSON.parse(line);
      if (header?.kiln_snapshot && typeof header.id === "string") {
        return header.id;
      }
      break;
    }
  } catch (error) {
    if (!(error instanceof SyntaxError)) {
      throw error;
    }
  } finally {
    await file.close();
  }
  throw new KilnError(`${path} is not the state of a snapshot`);
}

async function syncDirectory(path: string): Promise<void> {
  const directory = await open(path);
  try {
    await directory.sync();
  } finally {
    await directory.close();
  }
}
