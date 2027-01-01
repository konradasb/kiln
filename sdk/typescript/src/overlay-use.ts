/**
 * New overlays that several requests use at the same time.
 *
 * `addDisk` creates a missing overlay, and removes it if the VM refuses the disk. Another call can add
 * a disk with the same overlay meanwhile. It finds the file, and its VM can accept the disk, whose data
 * would be lost with the file. The last call therefore removes the overlay, and only if no VM has used
 * it.
 */

import { rmSync, statSync } from "node:fs";

/** The overlays of the current calls, by their absolute paths. */
const uses = new Map<string, { calls: number; isNew: boolean; isUsed: boolean }>();

/** The use of an overlay by one call, which begins before the file is opened. */
export class OverlayUse {
  readonly #path: string;
  /** Whether this call has created the file. */
  isNew = false;
  /** Whether a VM uses the file, or may use it. */
  isUsed = false;

  constructor(path: string) {
    this.#path = path;
    const use = uses.get(path) ?? { calls: 0, isNew: false, isUsed: false };
    use.calls += 1;
    uses.set(path, use);
  }

  /**
   * Removes the file if this was the last call, and no VM uses the new file. A VM writes to the file as
   * soon as it accepts the disk, so a file with content belongs to a VM of another program.
   */
  end(): void {
    const use = uses.get(this.#path);
    if (use === undefined) {
      return;
    }
    use.calls -= 1;
    use.isNew ||= this.isNew;
    use.isUsed ||= this.isUsed;
    if (use.calls > 0) {
      return;
    }
    uses.delete(this.#path);
    // No other call can begin between these synchronous operations.
    if (use.isNew && !use.isUsed && statSync(this.#path, { throwIfNoEntry: false })?.size === 0) {
      rmSync(this.#path, { force: true });
    }
  }
}
