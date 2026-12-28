/** The files with which the host kernel serves a network card. */

import { type FileHandle, open } from "node:fs/promises";

import type { NetworkSpec } from "./documents.js";

const VHOST_NET = "/dev/vhost-net";

/** Returns a file for each queue pair of a card, or none if the card does not have `vhost`. */
export async function openVhost({ vhost, queues }: NetworkSpec): Promise<FileHandle[]> {
  const handles: FileHandle[] = [];
  const count = vhost ? (queues ?? 1) : 0;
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
