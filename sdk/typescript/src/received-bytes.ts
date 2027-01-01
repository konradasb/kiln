/** Bytes of a sender that is not trusted, which can arrive in pieces of any size. */

const MIN_CAPACITY = 64 << 10;

/**
 * Collects pieces in a single buffer.
 *
 * A list of the pieces could need far more memory than their content: each piece is an object, and can
 * keep the whole buffer alive in which it was received.
 */
export class ReceivedBytes {
  #buffer: Buffer = Buffer.alloc(0);
  #size = 0;

  /** The number of bytes. */
  get size(): number {
    return this.#size;
  }

  /** Copies a piece to the end. */
  append(piece: Buffer): void {
    const size = this.#size + piece.length;
    if (size > this.#buffer.length) {
      const larger = Buffer.allocUnsafe(Math.max(2 * this.#buffer.length, size, MIN_CAPACITY));
      this.content().copy(larger);
      this.#buffer = larger;
    }
    piece.copy(this.#buffer, this.#size);
    this.#size = size;
  }

  /** Returns the collected bytes, without a copy. */
  content(): Buffer {
    return this.#buffer.subarray(0, this.#size);
  }
}

/** Returns all bytes of a stream whose sender has a limit. */
export async function collectBytes(pieces: AsyncIterable<Buffer>): Promise<Buffer> {
  const received = new ReceivedBytes();
  for await (const piece of pieces) {
    received.append(piece);
  }
  return received.content();
}
