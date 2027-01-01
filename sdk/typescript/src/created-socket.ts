/**
 * Sockets that this program, or a relay, has created for other processes.
 *
 * Once no process listens on a socket, another program can replace it at the same path, for example
 * to start a VM there. A cleanup must neither remove the new socket nor send it requests.
 */

import { type BigIntStats, lstatSync, rmSync } from "node:fs";

/** A socket that this program or a relay has created. */
export class CreatedSocket {
  /** The path. */
  readonly path: string;
  readonly #file: BigIntStats;

  /**
   * Remembers the socket at a path. Its creator must still listen on it, so that no other program
   * can have replaced it.
   */
  constructor(path: string, file: BigIntStats = lstatSync(path, { bigint: true })) {
    this.path = path;
    this.#file = file;
  }

  /** Returns the socket at a path, or nothing if the path is free. */
  static find(path: string): CreatedSocket | undefined {
    const file = lstatSync(path, { bigint: true, throwIfNoEntry: false });
    return file && new CreatedSocket(path, file);
  }

  /** Returns whether the socket is still at its path. */
  isPresent(): boolean {
    const file = lstatSync(this.path, { bigint: true, throwIfNoEntry: false });
    // Some file systems give the number of a removed file to the next one. The last modification of
    // a socket is its creation.
    return (
      file?.dev === this.#file.dev &&
      file.ino === this.#file.ino &&
      file.mtimeNs === this.#file.mtimeNs
    );
  }

  /** Removes the socket, unless its path is free or belongs to another one. */
  remove(): void {
    if (this.isPresent()) {
      rmSync(this.path, { force: true });
    }
  }
}
