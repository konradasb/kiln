/**
 * Reads snapshot streams, which a VM on another host sends in its response.
 *
 * https://github.com/konradasb/kiln/blob/main/docs/snapshot-format.md describes the format.
 */

import { crc32 } from "node:zlib";

import { parseDocument } from "./checked-document.js";
import { connectionError } from "./connection.js";
import type { Snapshot } from "./documents.js";
import { ConnectionLostError, InvalidResponseError } from "./errors.js";
import { ReceivedBytes } from "./received-bytes.js";
import { formatSize } from "./sizes.js";
import { isUsableId, NewSnapshot } from "./snapshots.js";

const STREAM_FORMAT = 1;
const MAX_LINE_SIZE = 4 << 10;
/** The maximum size of the file `state`, which Kiln has too. */
const MAX_STATE_SIZE = (256 << 20) + 4097;
const NEWLINE = 0x0a;

/** An object of unknown content. */
type Fields = Record<string, unknown>;

/** The file `state`, and what its first line says. */
interface State {
  content: Buffer;
  snapshot: Snapshot;
  /** The names and sizes of the files that must follow, as far as their sizes are known. */
  expected: { name: string; size?: number }[];
}

/** Stores a stream in a new directory. No directory is left if this fails. */
export async function storeSnapshot(
  input: AsyncIterable<Buffer>,
  directory: string,
): Promise<Snapshot> {
  const reader = new RecordReader(input);
  const { content, snapshot, expected } = await readState(reader);
  const parent = snapshot.parent ?? undefined;
  const created = await NewSnapshot.create(directory, snapshot.disks ?? [], parent);
  try {
    await storeFiles(reader, expected, created);
    // `state` makes the snapshot complete, so it is written after the others are on disk.
    await created.sync();
    await created.write("state", 0, content);
    await created.sync();
  } catch (error) {
    await created.remove();
    throw error;
  }
  await created.close();
  return snapshot;
}

/** Reads the first file, which must be `state`. */
async function readState(reader: RecordReader): Promise<State> {
  const format = (await reader.readRecord()).kiln_snapshot_stream;
  if (format !== STREAM_FORMAT) {
    throw damaged(`its format is ${JSON.stringify(format)}`);
  }
  const { file } = await reader.readRecord();
  const size = isObject(file) && file.name === "state" ? sizeIn(file, "bytes") : Infinity;
  if (size > MAX_STATE_SIZE) {
    throw damaged("it does not start with the state");
  }
  // Memory is allocated only for data that arrives, not for a size that the stream claims.
  const received = new ReceivedBytes();
  let end = 0;
  while (end < size) {
    const { data } = await reader.readRecord();
    const length = isObject(data) && data.position === end ? sizeIn(data, "bytes") : 0;
    if (length === 0 || length > size - end) {
      throw damaged("its state has a gap");
    }
    for await (const piece of reader.readData(length)) {
      received.append(piece);
    }
    end += length;
  }
  const content = received.content();
  return { content, ...parseState(content) };
}

/** Returns what the first line of `state` says. */
function parseState(content: Buffer): Omit<State, "content"> {
  const length = content.subarray(0, MAX_LINE_SIZE).indexOf(NEWLINE);
  if (length < 0) {
    // Kiln has this limit too. It also limits the number of disks, each of which has an open file.
    throw damaged("the first line of its state is too long");
  }
  const header = parseObject(content.subarray(0, length).toString());
  const memorySize = sizeIn(header, "memory_bytes");
  const disks = Array.isArray(header.disks) ? header.disks.map((disk) => disk?.id) : [];
  const { id, parent, kiln, architecture, created } = header;
  const fields = { id, parent, kiln, architecture, created, disks };
  const document = JSON.stringify({ ...fields, memory_size: formatSize(memorySize) });
  const snapshot = parseDocument<Snapshot>("Snapshot", document);
  if (new Set(disks).size < disks.length) {
    throw damaged("it has a disk twice");
  }
  const expected: State["expected"] = [{ name: "memory", size: memorySize }];
  if (typeof parent === "string") {
    expected.unshift({ name: "changed-pages" });
  }
  for (const disk of disks) {
    if (!isUsableId(disk)) {
      throw damaged(`a disk has the ID ${JSON.stringify(disk)}`);
    }
    expected.push({ name: `disk-${disk}` });
  }
  return { snapshot, expected };
}

/**
 * Stores all files after `state`. Content that is not in the stream is zeros. The stream is known to
 * be complete and undamaged only once this has returned.
 */
async function storeFiles(
  reader: RecordReader,
  expected: State["expected"],
  created: NewSnapshot,
): Promise<void> {
  let name = "";
  // The size of the current file, and the end of the content that it has so far.
  let size = 0;
  let end = 0;
  while (true) {
    const { file, data } = await reader.readRecord();
    if (isObject(file)) {
      const next = expected.shift();
      if (next === undefined || file.name !== next.name) {
        throw damaged("it has an unexpected file");
      }
      name = next.name;
      size = sizeIn(file, "bytes");
      end = 0;
      if (size !== (next.size ?? size)) {
        throw damaged("a file has the wrong size");
      }
      await created.resize(name, size);
    } else if (isObject(data)) {
      const position = sizeIn(data, "position");
      const length = sizeIn(data, "bytes");
      if (position < end || length > size - position) {
        throw damaged("a block of data is out of place");
      }
      end = position;
      for await (const piece of reader.readData(length)) {
        await created.write(name, end, piece);
        end += piece.length;
      }
    } else if (!reader.hasEnded) {
      throw damaged("a record is invalid");
    } else if (expected.length > 0) {
      throw damaged("it lacks a file");
    } else {
      return;
    }
  }
}

/** Reads the records of a stream, and keeps the checksum of what it has read. */
class RecordReader {
  /** Whether the last record was the end of the stream, with the right checksum. */
  hasEnded = false;
  readonly #input: AsyncIterator<Buffer>;
  #rest: Buffer = Buffer.alloc(0);
  #checksum = 0;

  constructor(input: AsyncIterable<Buffer>) {
    this.#input = input[Symbol.asyncIterator]();
  }

  /** Reads a line. */
  async readRecord(): Promise<Fields> {
    const line = await this.#readLine();
    const record = parseObject(line.toString());
    if ("end" in record) {
      const checksum = this.#checksum.toString(16).padStart(8, "0");
      if (!isObject(record.end) || record.end.crc32 !== checksum) {
        throw damaged("the checksum does not match");
      }
      this.hasEnded = true;
    }
    this.#checksum = crc32(line, this.#checksum);
    return record;
  }

  /** Reads the data that follows a record, in pieces of any size. */
  async *readData(size: number): AsyncGenerator<Buffer, void, void> {
    let missing = size;
    while (missing > 0) {
      if (this.#rest.length === 0) {
        this.#rest = await this.#readMore();
      }
      const piece = this.#rest.subarray(0, missing);
      this.#rest = this.#rest.subarray(piece.length);
      missing -= piece.length;
      this.#checksum = crc32(piece, this.#checksum);
      yield piece;
    }
  }

  async #readLine(): Promise<Buffer> {
    let end = this.#rest.indexOf(NEWLINE);
    while (end < 0 && this.#rest.length < MAX_LINE_SIZE) {
      this.#rest = Buffer.concat([this.#rest, await this.#readMore()]);
      end = this.#rest.indexOf(NEWLINE);
    }
    if (end < 0 || end >= MAX_LINE_SIZE) {
      throw damaged("a line is too long");
    }
    const line = this.#rest.subarray(0, end + 1);
    this.#rest = this.#rest.subarray(end + 1);
    return line;
  }

  async #readMore(): Promise<Buffer> {
    let next: IteratorResult<Buffer>;
    try {
      next = await this.#input.next();
    } catch (error) {
      throw connectionError(error);
    }
    if (next.done) {
      throw new ConnectionLostError("the snapshot stream is incomplete");
    }
    return next.value;
  }
}

function parseObject(text: string): Fields {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    // The value stays undefined, which is no object either.
  }
  if (!isObject(value)) {
    throw damaged("a record is invalid");
  }
  return value;
}

function isObject(value: unknown): value is Fields {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Returns a field with a number of bytes. */
function sizeIn(fields: Fields, name: string): number {
  const value = fields[name];
  if (!Number.isSafeInteger(value) || (value as number) < 0) {
    throw damaged(`${name} is ${JSON.stringify(value)}`);
  }
  return value as number;
}

function damaged(problem: string): InvalidResponseError {
  return new InvalidResponseError(`the snapshot stream is damaged: ${problem}`);
}
