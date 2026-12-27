//! The guest of the measurements of forks and pauses. The benchmark files do not contain it, but
//! the record of the method does.

import { readRepositoryFile } from "../../repository.ts";

/** The memory of the guest, and the part of it that the guest has used. */
export const GUEST = { usedMebibytes: 200, mebibytes: 512 };

const RECORD = "docs/decisions/0006-how-benchmarks-compare-vmms.md";

/** Fails if the method describes another guest than the drawings. */
export function checkGuest(): void {
  const statement = `used ${GUEST.usedMebibytes} MiB of its ${GUEST.mebibytes}`;
  if (!readRepositoryFile(RECORD).replace(/\s+/g, " ").includes(statement)) {
    throw new Error(`${RECORD} no longer says that the parent has "${statement}"`);
  }
}
