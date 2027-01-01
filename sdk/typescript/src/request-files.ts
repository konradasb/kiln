/**
 * The files that go with a request.
 *
 * The process of a VM can open nothing, so this package opens the files and passes them.
 */

import { randomBytes } from "node:crypto";
import { constants } from "node:fs";
import { type FileHandle, open, unlink } from "node:fs/promises";
import { join } from "node:path";

import type { DiskSpec, NetworkSpec, NewNetwork, OverlayFiles } from "./documents.js";
import type { ChildNetwork } from "./forks.js";
import { descriptorCount, type PassedFile, queueDescriptors } from "./relay.js";
import { mtuOf } from "./tap.js";
import { openVhost } from "./vhost.js";

const NEW_FILE = constants.O_RDWR | constants.O_CREAT | constants.O_EXCL;

/** A network that exists already. */
type ExistingNetwork = Exclude<ChildNetwork, { create: true }>;

/**
 * Returns the flag that every open of a file of the disk needs.
 *
 * The process of a VM cannot change the flags of a file that it receives. Only Linux has `O_DIRECT`,
 * and Kiln supports direct I/O only there.
 */
export function directFlag(disk: DiskSpec | undefined): number {
  return disk?.direct_io ? (constants.O_DIRECT ?? 0) : 0;
}

/** The files that go with one request. Each method returns their positions in the request. */
export class RequestFiles {
  /** The files, in their order. */
  readonly passed: PassedFile[] = [];
  readonly #handles: FileHandle[] = [];

  /** Closes the files that this object opened. The process of the VM has its own descriptors. */
  async close(): Promise<void> {
    for (const handle of this.#handles.splice(0)) {
      await handle.close();
    }
  }

  /** Adds a file, and returns the position of its first descriptor. */
  pass(file: PassedFile): { fd: number } {
    const fd = descriptorCount(this.passed);
    this.passed.push(file);
    return { fd };
  }

  /** Adds the descriptor of an open file, if there is one. */
  passDescriptor(descriptor: number | undefined): { fd: number } | undefined {
    return descriptor === undefined ? undefined : this.pass({ descriptor });
  }

  /** Opens a file, and adds it. */
  async open(path: string, flags: string | number): Promise<{ fd: number }> {
    const handle = await open(path, flags, 0o600);
    this.#handles.push(handle);
    return this.pass({ descriptor: handle.fd });
  }

  /**
   * Creates an overlay. A file system that refuses `O_DIRECT` can do so after it has created the file,
   * so the file is created without this flag.
   */
  async createOverlay(path: string): Promise<void> {
    this.#handles.push(await open(path, NEW_FILE, 0o600));
  }

  /** Opens an overlay twice. The second file is read-only, for a later fork. */
  async openOverlay(path: string, disk: DiskSpec): Promise<OverlayFiles> {
    const flag = directFlag(disk);
    const writable = await this.open(path, constants.O_RDWR | flag);
    return { writable, readable: await this.open(path, constants.O_RDONLY | flag) };
  }

  /** Creates an unnamed overlay on the file system of a directory, and opens it twice. */
  async openTemporaryOverlay(directory: string, disk: DiskSpec): Promise<OverlayFiles> {
    const path = join(directory, `.kiln-overlay-${randomBytes(8).toString("hex")}`);
    await this.createOverlay(path);
    try {
      return await this.openOverlay(path, disk);
    } finally {
      await unlink(path);
    }
  }

  /** Returns the descriptors of vhost-net for a card. This object opens them for a tap device. */
  async vhostOf(network: ExistingNetwork, card: NetworkSpec): Promise<number[]> {
    if ("device" in network) {
      return network.vhost ?? [];
    }
    const handles = await openVhost(card);
    this.#handles.push(...handles);
    return handles.map(({ fd }) => fd);
  }

  /** Adds the files of a network. The relay opens a tap device. */
  async passNetwork(
    network: ExistingNetwork,
    card: NetworkSpec,
    vhost: readonly number[],
  ): Promise<NewNetwork> {
    const [device, ...otherQueues] =
      "device" in network
        ? [network.device, ...(network.otherQueues ?? [])].map((descriptor) =>
            this.pass({ descriptor }),
          )
        : this.#passTap(network.tap, card.queues ?? 1);
    return {
      mtu: "device" in network ? network.mtu : await mtuOf(network.tap),
      device,
      other_queues: otherQueues,
      rules: this.passDescriptor(network.rules),
      address: network.address,
      ...(vhost.length ? { vhost: vhost.map((descriptor) => this.pass({ descriptor })) } : {}),
    } as NewNetwork;
  }

  /** Adds a tap device, which has a descriptor for each queue. */
  #passTap(tap: string, queues: number): { fd: number }[] {
    return queueDescriptors(this.pass({ tap, queues }).fd, queues);
  }
}
