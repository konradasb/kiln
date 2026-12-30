/** The files with which the host kernel serves a network card. */

import { type FileHandle, open } from "node:fs/promises";

import type { NetworkSpec, Version, Vm } from "./documents.js";
import { MAX_PASSED_FILES } from "./relay.js";

const VHOST_NET = "/dev/vhost-net";

/** Returns a file for each queue pair of a card, or none if the card does not have `vhost`. */
export async function openVhost({ vhost, queues }: NetworkSpec): Promise<FileHandle[]> {
  const handles: FileHandle[] = [];
  const count = vhost ? (queues ?? 1) : 0;
  // The number can come from the process of a VM, and must not use up the files of this program.
  if (count > MAX_PASSED_FILES) {
    throw new RangeError(`${count} queue pairs have more files than a request`);
  }
  try {
    while (handles.length < count) {
      handles.push(await open(VHOST_NET, "r+"));
    }
  } catch (error) {
    for (const handle of handles) {
      await handle.close();
    }
    throw error;
  }
  return handles;
}

/**
 * Returns the parent of a fork without `vhost` if its process refuses the files, as Kiln 1.0 does.
 * Kiln then serves the cards of the children itself. `version` is called only if a card has
 * `vhost`.
 */
export async function withoutUnacceptedVhost(vm: Vm, version: () => Promise<Version>): Promise<Vm> {
  const cards = vm.spec.networks ?? [];
  if (!cards.some(({ vhost }) => vhost) || acceptsFiles((await version()).api)) {
    return vm;
  }
  return {
    ...vm,
    spec: { ...vm.spec, networks: cards.map((card) => ({ ...card, vhost: false })) },
  };
}

/** Returns whether the API has the files of vhost-net, which are new in version 1.4. */
function acceptsFiles(api: string): boolean {
  return Number(/^1\.(\d+)$/.exec(api)?.[1] ?? 0) >= 4;
}
