/**
 * Opens the files of devices that are added to a running VM.
 *
 * The process of a VM can open nothing, so this package opens the files and passes them.
 */

import { randomBytes } from "node:crypto";
import { constants } from "node:fs";
import { type FileHandle, open, stat, unlink } from "node:fs/promises";
import { join, resolve } from "node:path";

import type {
  AddDisk,
  AddHostDevice,
  AddNetwork,
  AddPmem,
  AddShare,
  AddVhostUser,
  DiskSpec,
  HostDeviceSpec,
  NetworkSpec,
  OverlayFiles,
  PmemSpec,
  ShareSpec,
  VhostUserSpec,
  Vm,
} from "./documents.js";
import type { ChildNetwork } from "./forks.js";
import { OverlayUse } from "./overlay-use.js";
import { descriptorCount, type PassedFile, queueDescriptors } from "./relay.js";
import { mtuOf } from "./tap.js";
import { findVfioFiles } from "./vfio.js";
import { openVhost } from "./vhost.js";

/** The flags for an overlay that must not exist yet. */
export const NEW_FILE = constants.O_RDWR | constants.O_CREAT | constants.O_EXCL;

/**
 * Returns the flag that every open of a file of the disk needs.
 *
 * The process of a VM cannot change the flags of a file that it receives. Only Linux has `O_DIRECT`,
 * and VMs run only there.
 */
export function directFlag(disk: DiskSpec | undefined): number {
  return disk?.direct_io ? (constants.O_DIRECT ?? 0) : 0;
}

/** Returns the backend that the spec of a network card describes, if this package can open it. */
function defaultBackend(card: NetworkSpec): ChildNetwork | undefined {
  if (card.tap) {
    return { tap: card.tap };
  }
  const isNew = card.backend === "automatic" || (card.backend === "user" && !card.socket);
  return isNew ? { create: true } : undefined;
}

/** The files of a new device. */
export class NewDevice {
  /** The files that go with the request. */
  readonly files: PassedFile[] = [];
  readonly #handles: FileHandle[] = [];
  /** The use of the persistent overlay, if the disk has one. */
  overlay: OverlayUse | undefined;

  /** Closes the files. The process of the VM has its own descriptors. */
  async close(): Promise<void> {
    for (const handle of this.#handles.splice(0)) {
      await handle.close();
    }
    this.overlay?.end();
    this.overlay = undefined;
  }

  /**
   * Opens the files of a disk, and creates its overlay if it does not exist. The relay connects to
   * the disk server, if there is one.
   */
  async disk(given: DiskSpec): Promise<AddDisk> {
    if (given.referenced_files?.length) {
      throw new TypeError(
        "a disk with referenced files cannot be added to a running VM; " +
          "convert its image with `kiln disk convert`",
      );
    }
    const { overlay, temporary_overlay } = given;
    const disk: DiskSpec = {
      ...given,
      path: resolve(given.path),
      ...(overlay ? { overlay: resolve(overlay) } : {}),
      ...(temporary_overlay ? { temporary_overlay: resolve(temporary_overlay) } : {}),
    };
    if (disk.overlay) {
      this.overlay = new OverlayUse(disk.overlay);
    }
    const sources = disk.server ? this.#passServed(disk) : { image: await this.#openImage(disk) };
    const files = await this.#overlay(disk, directFlag(disk));
    return { disk, ...sources, ...(files ? { overlay: files } : {}) };
  }

  /** Adds the device of a network card. The relay opens a tap device or creates a network. */
  async network(card: NetworkSpec, backend: ChildNetwork | undefined): Promise<AddNetwork> {
    const network = backend ?? defaultBackend(card);
    if (network === undefined) {
      throw new TypeError("the network card requires a tap device or an open device");
    }
    if ("create" in network) {
      const document = { network: card } as AddNetwork;
      this.files.push({
        network: card,
        onCreated: ({ device, other_queues, mtu, rules, address }) =>
          Object.assign(document, { device, other_queues, mtu, rules, address }),
      });
      return document;
    }
    const mtu = "device" in network ? network.mtu : await mtuOf(network.tap);
    const [device, ...otherQueues] =
      "device" in network
        ? [network.device, ...(network.otherQueues ?? [])].map((file) => this.#pass(file))
        : this.#passTap(network.tap, card.queues ?? 1);
    const vhost = "device" in network ? (network.vhost ?? []) : await this.#openVhost(card);
    return {
      network: card,
      device,
      other_queues: otherQueues,
      ...(vhost.length ? { vhost: vhost.map((descriptor) => this.#pass(descriptor)) } : {}),
      mtu,
      rules: network.rules === undefined ? undefined : this.#pass(network.rules),
      address: network.address,
    } as AddNetwork;
  }

  async #openVhost(card: NetworkSpec): Promise<number[]> {
    const handles = await openVhost(card);
    this.#handles.push(...handles);
    return handles.map(({ fd }) => fd);
  }

  /**
   * Opens a shared directory. The process that serves the directory lets the guest write only with
   * `O_APPEND`, which has no other effect on a directory.
   */
  async share(given: ShareSpec): Promise<AddShare> {
    const share = { ...given, path: resolve(given.path) };
    const { O_RDONLY, O_DIRECTORY, O_APPEND } = constants;
    const flags = O_RDONLY | O_DIRECTORY | (share.read_only ? 0 : O_APPEND);
    return { share, directory: await this.#open(share.path, flags) };
  }

  /** Adds the files of a vhost-user device. The relay connects to the back end. */
  vhostUser(given: VhostUserSpec): AddVhostUser {
    const vhost_user = { ...given, socket: resolve(given.socket) };
    const fd = descriptorCount(this.files);
    this.files.push({ vhostUser: vhost_user });
    return { vhost_user, connection: { fd }, directory: { fd: fd + 1 } };
  }

  /** Opens the image of a pmem device. */
  async pmem(given: PmemSpec): Promise<AddPmem> {
    const pmem = { ...given, path: resolve(given.path) };
    const flags = await flagsOfImage(pmem.path, pmem.read_only ?? false);
    return { pmem, image: await this.#open(pmem.path, flags) };
  }

  /** Opens the files of a PCI device of the host. */
  async hostDevice(host_device: HostDeviceSpec): Promise<AddHostDevice> {
    const { device, memory, group } = await findVfioFiles(host_device.address);
    return {
      host_device,
      device: await this.#open(device, "r+"),
      memory: await this.#open(memory, "r+"),
      ...(group === undefined ? {} : { group }),
    };
  }

  /** Opens an overlay twice. The second file is read-only, for a later fork. */
  async #overlay(
    { overlay, temporary_overlay }: DiskSpec,
    flag: number,
  ): Promise<OverlayFiles | undefined> {
    if (temporary_overlay) {
      const path = join(temporary_overlay, `.kiln-overlay-${randomBytes(8).toString("hex")}`);
      await this.#create(path);
      try {
        return await this.#openTwice(path, flag);
      } finally {
        await unlink(path);
      }
    }
    if (!overlay) {
      return undefined;
    }
    try {
      await this.#create(overlay);
      if (this.overlay) {
        this.overlay.isNew = true;
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") {
        throw error;
      }
    }
    return this.#openTwice(overlay, flag);
  }

  /**
   * Creates a file. A file system that refuses `O_DIRECT` can do so after it has created the file, so
   * the file is created without this flag.
   */
  async #create(path: string): Promise<void> {
    this.#handles.push(await open(path, NEW_FILE, 0o600));
  }

  async #openTwice(path: string, flag: number): Promise<OverlayFiles> {
    const writable = await this.#open(path, constants.O_RDWR | flag);
    return { writable, readable: await this.#open(path, constants.O_RDONLY | flag) };
  }

  async #openImage(disk: DiskSpec) {
    const { path, read_only, overlay, temporary_overlay } = disk;
    const isReadOnly = read_only || Boolean(overlay || temporary_overlay);
    return this.#open(path, (await flagsOfImage(path, isReadOnly)) | directFlag(disk));
  }

  async #open(path: string, flags: string | number): Promise<{ fd: number }> {
    const handle = await open(path, flags, 0o600);
    this.#handles.push(handle);
    return this.#pass(handle.fd);
  }

  #pass(descriptor: number): { fd: number } {
    this.files.push({ descriptor });
    return { fd: descriptorCount(this.files) - 1 };
  }

  /** Adds the connection to a disk server, and the directory of its socket. */
  #passServed(disk: DiskSpec): Pick<AddDisk, "image" | "server_directory"> {
    const fd = descriptorCount(this.files);
    this.files.push({ served: disk });
    return { image: { fd }, server_directory: { fd: fd + 1 } };
  }

  /** Adds a tap device, which has a descriptor for each queue. */
  #passTap(tap: string, queues: number): { fd: number }[] {
    const first = descriptorCount(this.files);
    this.files.push({ tap, queues });
    return queueDescriptors(first, queues);
  }
}

/** Returns whether a shared directory has this tag. */
export function hasShare({ spec }: Vm, tag: string): boolean {
  return (spec.shares ?? []).some((share) => share.tag === tag);
}

/** Returns whether a device of the VM other than a shared directory has this ID. */
export function hasDevice({ spec }: Vm, id: string): boolean {
  const { disks = [], networks = [], vhost_user = [], pmem = [], host_devices = [] } = spec;
  const devices = [...disks, ...networks, ...vhost_user, ...pmem, ...host_devices];
  return devices.some((device) => device.id === id);
}

/** Returns the first ID with this prefix that no device of the VM has. */
export function freeId(vm: Vm, prefix: string): string {
  for (let number = 0; ; number += 1) {
    const id = `${prefix}${number}`;
    if (!hasDevice(vm, id) && !hasShare(vm, id)) {
      return id;
    }
  }
}

async function flagsOfImage(path: string, isReadOnly: boolean): Promise<number> {
  // The open of a FIFO could block forever.
  const status = await stat(path);
  if (!status.isFile() && !status.isBlockDevice()) {
    throw new TypeError(`${path} is neither a regular file nor a block device`);
  }
  if (isReadOnly) {
    return constants.O_RDONLY;
  }
  // The exclusive open fails if the host has mounted the device.
  return status.isBlockDevice() ? constants.O_RDWR | constants.O_EXCL : constants.O_RDWR;
}
