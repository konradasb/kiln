/** Tap devices of the host. */

import { readFile } from "node:fs/promises";

import { KilnError } from "./errors.js";

/** Returns the MTU of a network device. `/sys` must be that of this network namespace. */
export async function mtuOf(tap: string): Promise<number> {
  if (!/^[^/\s]{1,15}$/.test(tap) || tap === "." || tap === "..") {
    throw new TypeError(`${JSON.stringify(tap)} is not the name of a network device`);
  }
  try {
    return Number(await readFile(`/sys/class/net/${tap}/mtu`, "utf8"));
  } catch (error) {
    throw new KilnError(`the tap device ${tap} does not exist`, { cause: error });
  }
}
