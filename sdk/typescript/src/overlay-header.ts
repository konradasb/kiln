/** Recognizes the overlays of Kiln by their header, which docs/overlay-format.md describes. */

import { constants } from "node:fs";
import { open, stat } from "node:fs/promises";

import { messageOf } from "./connection.js";
import { KilnError } from "./errors.js";

const SIZE = 4096;
const SIGNATURE = Buffer.from("KILN-OVL");
const MAX_STATE = 3;

/** The offset of the reserved part of the header, by the version of the format. */
const RESERVED_FROM = new Map([
  [1, 56],
  [2, 72],
]);

/**
 * Throws an error unless a file is an overlay of Kiln. The path comes from the process of the VM, and
 * decides where this program creates a file to which that process can write.
 */
export async function checkOverlay(path: string): Promise<void> {
  const hint = "specify the location of the new overlay";
  let header: Buffer | undefined;
  try {
    header = await readHeader(path);
  } catch (error) {
    const problem = `cannot read the overlay ${path}: ${messageOf(error)}; ${hint}`;
    throw new KilnError(problem, { cause: error });
  }
  if (header === undefined || !isHeader(header)) {
    throw new KilnError(`${path} is not an overlay of a known version; ${hint}`);
  }
}

/** Reads the start of a regular file. Returns nothing for other files. */
async function readHeader(path: string): Promise<Buffer | undefined> {
  // Opening another kind of file can block or have an effect on a device.
  if (!(await stat(path)).isFile()) {
    return undefined;
  }
  const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    const { buffer, bytesRead } = await file.read(Buffer.alloc(SIZE), 0, SIZE, 0);
    return buffer.subarray(0, bytesRead);
  } finally {
    await file.close();
  }
}

function isHeader(header: Buffer): boolean {
  if (header.length !== SIZE || !header.subarray(0, SIGNATURE.length).equals(SIGNATURE)) {
    return false;
  }
  const reserved = RESERVED_FROM.get(header.readUInt32LE(8));
  return (
    reserved !== undefined &&
    header.readUInt32LE(12) <= MAX_STATE &&
    header.subarray(reserved).every((byte) => byte === 0)
  );
}
