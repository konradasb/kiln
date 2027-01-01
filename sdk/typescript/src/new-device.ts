/**
 * Opens the files of devices that are added to a running VM.
 */

import { constants } from "node:fs";
import { stat } from "node:fs/promises";
import { resolve } from "node:path";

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
import type { PassedFile } from "./relay.js";
import { directFlag, RequestFiles } from "./request-files.js";
import { findVfioFiles } from "./vfio.js";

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
  readonly #files = new RequestFiles();
  /** The use of the persistent overlay, if the disk has one. */
  overlay: OverlayUse | undefined;

  /** The files that go with the request. */
  get files(): readonly PassedFile[] {
    return this.#files.passed;
  }

  /** Closes the files, and ends the use of the overlay. */
  async close(): Promise<void> {
    await this.#files.close();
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
    const files = await this.#overlay(disk);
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
      this.#files.pass({
        network: card,
        onCreated: ({ device, other_queues, mtu, rules, address }) =>
          Object.assign(document, { device, other_queues, mtu, rules, address }),
      });
      return document;
    }
    const vhost = await this.#files.vhostOf(network, card);
    return { network: card, ...(await this.#files.passNetwork(network, card, vhost)) };
  }

  /**
   * Opens a shared directory. The process that serves the directory lets the guest write only with
   * `O_APPEND`, which has no other effect on a directory.
   */
  async share(given: ShareSpec): Promise<AddShare> {
    const share = { ...given, path: resolve(given.path) };
    const { O_RDONLY, O_DIRECTORY, O_APPEND } = constants;
    const flags = O_RDONLY | O_DIRECTORY | (share.read_only ? 0 : O_APPEND);
    return { share, directory: await this.#files.open(share.path, flags) };
  }

  /** Adds the files of a vhost-user device. The relay connects to the back end. */
  vhostUser(given: VhostUserSpec): AddVhostUser {
    const vhost_user = { ...given, socket: resolve(given.socket) };
    const { fd } = this.#files.pass({ vhostUser: vhost_user });
    return { vhost_user, connection: { fd }, directory: { fd: fd + 1 } };
  }

  /** Opens the image of a pmem device. */
  async pmem(given: PmemSpec): Promise<AddPmem> {
    const pmem = { ...given, path: resolve(given.path) };
    const flags = await flagsOfImage(pmem.path, pmem.read_only ?? false);
    return { pmem, image: await this.#files.open(pmem.path, flags) };
  }

  /** Opens the files of a PCI device of the host. */
  async hostDevice(host_device: HostDeviceSpec): Promise<AddHostDevice> {
    const { device, memory, group } = await findVfioFiles(host_device.address);
    return {
      host_device,
      device: await this.#files.open(device, "r+"),
      memory: await this.#files.open(memory, "r+"),
      ...(group === undefined ? {} : { group }),
    };
  }

  /** Opens the overlay of a disk, if it has one. */
  async #overlay(disk: DiskSpec): Promise<OverlayFiles | undefined> {
    const { overlay, temporary_overlay } = disk;
    if (temporary_overlay) {
      return this.#files.openTemporaryOverlay(temporary_overlay, disk);
    }
    if (!overlay) {
      return undefined;
    }
    try {
      await this.#files.createOverlay(overlay);
      if (this.overlay) {
        this.overlay.isNew = true;
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") {
        throw error;
      }
    }
    return this.#files.openOverlay(overlay, disk);
  }

  async #openImage(disk: DiskSpec) {
    const { path, read_only, overlay, temporary_overlay } = disk;
    const isReadOnly = read_only || Boolean(overlay || temporary_overlay);
    return this.#files.open(path, (await flagsOfImage(path, isReadOnly)) | directFlag(disk));
  }

  /** Adds the connection to a disk server, and the directory of its socket. */
  #passServed(disk: DiskSpec): Pick<AddDisk, "image" | "server_directory"> {
    const { fd } = this.#files.pass({ served: disk });
    return { image: { fd }, server_directory: { fd: fd + 1 } };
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
