/** New files for the process of a VM, which cannot open any, and the content of crash dumps. */

import { type FileHandle, open, unlink } from "node:fs/promises";

import { connectionError } from "./connection.js";
import type { Dump } from "./documents.js";
import { InvalidResponseError } from "./errors.js";

const HEADER_SIZE = 64;
const ENTRY_SIZE = 56;
const NOTES = 4;
/** The maximum size of all notes that are read from a dump. */
const MAX_NOTES_SIZE = 16n << 20n;

/** Creates a file that only this user can access. A failure of `write` removes it. */
export async function withNewFile<T>(
  path: string,
  write: (file: FileHandle) => Promise<T>,
): Promise<T> {
  const file = await open(path, "wx+", 0o600);
  try {
    return await write(file);
  } catch (error) {
    await unlink(path);
    throw error;
  } finally {
    await file.close();
  }
}

/** Stores a dump, and verifies that it is complete. */
export async function storeDump(input: AsyncIterable<Buffer>, file: FileHandle): Promise<Dump> {
  let size = 0;
  for await (const piece of receivedPieces(input)) {
    let written = 0;
    while (written < piece.length) {
      const { bytesWritten } = await file.write(piece, written, undefined, size);
      written += bytesWritten;
      size += bytesWritten;
    }
  }
  const dump = await readDump(file, BigInt(size));
  await file.sync();
  return dump;
}

/** Passes on the pieces of a response. In contrast to a failed write, a failed read is converted. */
async function* receivedPieces(input: AsyncIterable<Buffer>): AsyncGenerator<Buffer, void, void> {
  try {
    yield* input;
  } catch (error) {
    throw connectionError(error);
  }
}

/**
 * Returns the description of a stored dump. An interrupted connection looks like the end of the dump,
 * but the start of the dump contains its size.
 */
async function readDump(file: FileHandle, size: bigint): Promise<Dump> {
  const header = await readAt(file, 0, HEADER_SIZE);
  if (header.length < HEADER_SIZE || header.toString("latin1", 0, 4) !== "\x7fELF") {
    throw new InvalidResponseError("the response is not a complete crash dump");
  }
  const count = header.readUInt16LE(56);
  const table = await readAt(file, HEADER_SIZE, count * ENTRY_SIZE);
  const dump: Dump = {};
  let expected = 0n;
  // A hostile sender could otherwise have the same notes read thousands of times.
  let unread = MAX_NOTES_SIZE;
  for (let entry = 0; entry + ENTRY_SIZE <= table.length; entry += ENTRY_SIZE) {
    const contentSize = table.readBigUInt64LE(entry + 32);
    const position = table.readBigUInt64LE(entry + 8);
    const end = position + contentSize;
    expected = end > expected ? end : expected;
    if (table.readUInt32LE(entry) === NOTES && end <= size && contentSize <= unread) {
      unread -= contentSize;
      const notes = await readAt(file, Number(position), Number(contentSize));
      dump.kernel = kernelRelease(notes);
    }
  }
  if (table.length < count * ENTRY_SIZE || expected !== size) {
    throw new InvalidResponseError(`the crash dump is incomplete: ${size} of ${expected} bytes`);
  }
  return dump;
}

/** Returns the release in the description of a kernel, which the guest controls. */
function kernelRelease(notes: Buffer): string | null {
  return /OSRELEASE=([!-~]{1,64})\n/.exec(notes.toString("latin1"))?.[1] ?? null;
}

/** Reads up to `size` bytes, or fewer at the end of the file. */
async function readAt(file: FileHandle, position: number, size: number): Promise<Buffer> {
  const { buffer, bytesRead } = await file.read(Buffer.alloc(size), 0, size, position);
  return buffer.subarray(0, bytesRead);
}
