/**
 * Creates what the children of a VM need, and removes what no VM uses.
 *
 * The process of a VM can open nothing, so this package opens the files and passes them.
 */

import { randomBytes } from "node:crypto";
import { constants } from "node:fs";
import { type FileHandle, lstat, open, rm, unlink } from "node:fs/promises";
import { join, resolve } from "node:path";

import type { Client } from "./client.js";
import { connectOnce } from "./connection.js";
import { CreatedSocket } from "./created-socket.js";
import type {
  Forks as Answer,
  CreateForks,
  DiskSpec,
  NetworkSpec,
  NewChild,
  NewNetwork,
  NewOverlay,
  Vm,
} from "./documents.js";
import { InvalidResponseError, KilnError, ProblemError } from "./errors.js";
import type { Child, ChildNetwork, Forks, Overlay } from "./forks.js";
import { directFlag, NEW_FILE } from "./new-device.js";
import { checkOverlay } from "./overlay-header.js";
import { checkFileCount, descriptorCount, type PassedFile, queueDescriptors } from "./relay.js";
import { mtuOf } from "./tap.js";
import { openVhost } from "./vhost.js";

const PATIENCE_MS = 5000;

/** The parent, and what it is forked into. */
export interface ForkPlan {
  /** The client for the parent. */
  parent: Client;
  /** A client for the parent without a time limit for its requests. */
  patientParent: Client;
  /** Deletes the child that listens on a socket of this fork. */
  deleteChild: (socket: CreatedSocket, name: string, signal: AbortSignal) => Promise<void>;
  /** The parent. */
  vm: Vm;
  /** The children. */
  children: readonly Child[];
  /** The new overlays of the parent, by the IDs of its disks. */
  overlays: Record<string, Overlay>;
  /** Whether the children stay paused. */
  paused: boolean;
}

/** One fork, with the files that it needs. */
export class Forking {
  /** The files that go with the request. */
  readonly files: PassedFile[] = [];
  readonly #plan: ForkPlan;
  readonly #handles: FileHandle[] = [];
  /** The paths of the new overlays. */
  readonly #created: string[] = [];
  /** The paths at which the relay creates sockets. */
  readonly #sockets: string[] = [];
  /** The sockets that the relay has created, by path. */
  readonly #createdSockets = new Map<string, CreatedSocket>();
  #request: CreateForks = { children: [] };

  private constructor(plan: ForkPlan) {
    this.#plan = plan;
  }

  /** Creates the files for a fork. */
  static async prepare(plan: ForkPlan): Promise<Forking> {
    // The VM and each child get two files for each overlay.
    checkFileCount(2 * withOverlay(plan.vm).length * (1 + plan.children.length));
    const forking = new Forking(plan);
    try {
      const disks = await forking.#newOverlays(plan.overlays);
      const children: NewChild[] = [];
      for (const child of plan.children) {
        children.push(await forking.#newChild(child));
      }
      forking.#request = { disks, children, start: !plan.paused };
    } catch (error) {
      await forking.close();
      await removeAll(forking.#created);
      throw error;
    }
    return forking;
  }

  /** The document of the request. */
  get request(): CreateForks {
    return this.#request;
  }

  /** Closes the files. The processes of the VMs have their own descriptors. */
  async close(): Promise<void> {
    for (const handle of this.#handles.splice(0)) {
      await handle.close();
    }
  }

  /** Removes the files that no VM uses, and returns the result of the fork. */
  async finish(answer: Answer): Promise<Forks> {
    const { parent, children } = this.#plan;
    if (answer.children.length !== children.length) {
      throw new InvalidResponseError(`the response has ${answer.children.length} children`);
    }
    // The VM keeps its overlay if the guest had not written to it.
    const used = overlaysOf(answer.vm);
    const unused = overlayPaths(this.#request.disks).filter((path) => !used.has(path));
    const forked = answer.children.map(({ name, process, problem }, position) => {
      const child = children[position] as Child;
      const sent = this.#request.children[position] as NewChild;
      if (!process && !problem) {
        throw new InvalidResponseError(`the child ${name} has neither a process nor an error`);
      }
      if (!process) {
        unused.push(...overlayPaths(sent.disks));
        this.#removeSockets(socketsOf(child));
      }
      return {
        name,
        client: parent.withSocket(child.socket),
        ...(process ? { process } : {}),
        ...(problem ? { error: new ProblemError(problem) } : {}),
      };
    });
    // A file that cannot be removed does no harm.
    await removeAll(unused).catch(() => {});
    return { vm: answer.vm, children: forked };
  }

  /** Removes everything after a fork whose request may have arrived. */
  async undo(error: unknown): Promise<void> {
    if (!(error instanceof ProblemError)) {
      await this.#deleteChildren();
    }
    await this.#removeUnused();
  }

  /** Removes the files after a fork whose request was not sent. */
  async undoUnsent(): Promise<void> {
    await removeAll(this.#created);
    for (const path of this.#sockets) {
      // The relay may have been waiting because another fork had created this socket.
      const socket = CreatedSocket.find(path);
      if (await isAbandoned(path)) {
        socket?.remove();
      }
    }
  }

  /**
   * Deletes the children that exist although no response has arrived.
   *
   * Only a child still has the listening end of its socket, so no other process answers on it. A
   * request waits while the child is being created.
   */
  async #deleteChildren(): Promise<void> {
    for (const { name, socket } of this.#plan.children) {
      const created = this.#createdSockets.get(resolve(socket));
      if (created !== undefined) {
        const signal = AbortSignal.timeout(PATIENCE_MS);
        await ignoreFailure(this.#plan.deleteChild(created, name, signal));
      }
    }
  }

  /** Removes sockets that the relay has created, unless another process has replaced them. */
  #removeSockets(paths: readonly string[]): void {
    for (const path of paths) {
      this.#createdSockets.get(resolve(path))?.remove();
    }
  }

  /** Removes the files, except for overlays that the VM itself may write to now. */
  async #removeUnused(): Promise<void> {
    const { patientParent, vm } = this.#plan;
    const signal = AbortSignal.timeout(PATIENCE_MS);
    const now = await ignoreFailure(patientParent.vm(vm.name, { signal }));
    // A VM that does not answer in time is still busy, possibly with the fork.
    const own = signal.aborted ? overlayPaths(this.#request.disks) : [];
    const used = now === undefined ? new Set(own) : overlaysOf(now);
    this.#removeSockets(this.#sockets);
    for (const path of this.#created) {
      // If the VM has ended, an overlay with content may have been in use.
      if (!used.has(path) && (now !== undefined || !(await hasContent(path)))) {
        await rm(path, { force: true });
      }
    }
  }

  /** Adds a file to the request. */
  #pass(file: PassedFile): { fd: number } {
    this.files.push(file);
    return { fd: descriptorCount(this.files) - 1 };
  }

  #passDescriptor(descriptor: number | undefined): { fd: number } | undefined {
    return descriptor === undefined ? undefined : this.#pass({ descriptor });
  }

  /** Adds a tap device, which the relay opens. It has a descriptor for each queue. */
  #passTap(tap: string, queues: number): { fd: number }[] {
    const first = descriptorCount(this.files);
    this.files.push({ tap, queues });
    return queueDescriptors(first, queues);
  }

  /** Returns a network card of the parent. The VM refuses an unknown one. */
  #cardOf(card: string): NetworkSpec {
    return this.#plan.vm.spec.networks?.find(({ id }) => id === card) ?? {};
  }

  /** Opens the files of vhost-net for a card. Without them, Kiln serves the card itself. */
  async #openVhost(card: string): Promise<number[]> {
    const handles = (await ignoreFailure(openVhost(this.#cardOf(card)))) ?? [];
    this.#handles.push(...handles);
    return handles.map(({ fd }) => fd);
  }

  /** Adds a listening socket, which the relay creates. */
  async #listen(path: string): Promise<{ fd: number }> {
    // After a failure nobody could tell a socket of another VM from one that this fork created.
    if (await exists(path)) {
      throw new KilnError(`${path} already exists`);
    }
    this.#sockets.push(path);
    const onListening = (socket: CreatedSocket) => this.#createdSockets.set(path, socket);
    return this.#pass({ listen: path, onListening });
  }

  async #newChild(child: Child): Promise<NewChild> {
    const networks: [string, NewNetwork][] = [];
    for (const [id, network] of Object.entries(child.networks ?? {})) {
      networks.push([id, await this.#newNetwork(id, network)]);
    }
    const vsock = child.vsock === undefined ? undefined : resolve(child.vsock);
    return {
      name: child.name,
      listener: await this.#listen(resolve(child.socket)),
      stdin: this.#passDescriptor(child.stdin),
      stdout: this.#passDescriptor(child.stdout),
      stderr: this.#passDescriptor(child.stderr),
      keep: child.keepOutput,
      vsock: vsock && { listener: await this.#listen(vsock), socket: vsock, cid: child.cid },
      networks: Object.fromEntries(networks),
      disks: await this.#newOverlays(child.disks ?? {}),
      metadata: child.metadata,
    } as NewChild;
  }

  /** Adds a network that the relay creates. The relay also completes the returned document. */
  #passNewNetwork(card: string, ports: string[]): NewNetwork {
    const parent = this.#plan.vm.spec.networks?.find(({ id }) => id === card);
    if (parent?.backend !== "automatic" && parent?.backend !== "user") {
      throw new TypeError(`Kiln has not created the network of ${card}, and cannot create another`);
    }
    // The parent still uses its ports and its connection to passt.
    const { id, backend, queues } = parent;
    const document = {} as NewNetwork;
    this.files.push({
      network: { id, backend, queues, ports } as NetworkSpec,
      onCreated: (network) => Object.assign(document, network),
    });
    return document;
  }

  async #newNetwork(card: string, network: ChildNetwork): Promise<NewNetwork> {
    if ("create" in network) {
      return this.#passNewNetwork(card, network.ports ?? []);
    }
    const isOpen = "device" in network;
    const queues = isOpen
      ? [network.device, ...(network.otherQueues ?? [])].map((file) =>
          this.#pass({ descriptor: file }),
        )
      : this.#passTap(network.tap, this.#cardOf(card).queues ?? 1);
    const [device, ...otherQueues] = queues;
    const vhost = isOpen ? (network.vhost ?? []) : await this.#openVhost(card);
    return {
      mtu: isOpen ? network.mtu : await mtuOf(network.tap),
      device,
      other_queues: otherQueues,
      tap: network.tap,
      address: network.address,
      rules: this.#passDescriptor(network.rules),
      ports: network.ports ?? [],
      ...(vhost.length ? { vhost: vhost.map((descriptor) => this.#pass({ descriptor })) } : {}),
    } as NewNetwork;
  }

  /** Creates an overlay for each disk that has one: the given one, or one of the same kind. */
  async #newOverlays(given: Record<string, Overlay>): Promise<Record<string, NewOverlay>> {
    const disks = withOverlay(this.#plan.vm);
    for (const id of Object.keys(given)) {
      if (!disks.some((disk) => disk.id === id)) {
        throw new TypeError(`the VM has no disk ${id} with an overlay`);
      }
    }
    const overlays: [string, NewOverlay][] = [];
    for (const disk of disks) {
      const { id, overlay, temporary_overlay } = disk;
      const flag = directFlag(disk);
      if (!id) {
        continue;
      }
      if (Object.hasOwn(given, id)) {
        overlays.push([id, await this.#newOverlay(given[id] as Overlay, flag)]);
      } else if ((temporary_overlay || overlay)?.startsWith("/dev/fd/")) {
        // The number was only valid for the request that created the VM.
        throw new KilnError(
          `the overlay of the disk ${id} was passed as a file descriptor, so the location of a ` +
            "new one must be specified",
        );
      } else if (temporary_overlay) {
        const temporary = { temporaryDirectory: temporary_overlay };
        overlays.push([id, await this.#newOverlay(temporary, flag)]);
      } else {
        overlays.push([id, await this.#newOverlayBeside(overlay ?? "", flag)]);
      }
    }
    return Object.fromEntries(overlays);
  }

  /** Creates a file beside an overlay, with the first number that is free. */
  async #newOverlayBeside(path: string, flag: number): Promise<NewOverlay> {
    await checkOverlay(path);
    // An earlier fork may have added a number already.
    const base = path.replace(/\.[0-9]+$/, "");
    for (let number = 1; ; number += 1) {
      try {
        return await this.#newOverlay({ path: `${base}.${number}` }, flag);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EEXIST") {
          throw error;
        }
      }
    }
  }

  /** Creates an overlay, and opens it twice: as a layer it must not be writable. */
  async #newOverlay(overlay: Overlay, flag: number): Promise<NewOverlay> {
    if ("path" in overlay) {
      const path = resolve(overlay.path);
      await this.#create(path);
      this.#created.push(path);
      return { ...(await this.#openTwice(path, flag)), overlay: path };
    }
    const directory = resolve(overlay.temporaryDirectory);
    const path = join(directory, `.kiln-overlay-${randomBytes(8).toString("hex")}`);
    await this.#create(path);
    try {
      return { ...(await this.#openTwice(path, flag)), temporary_overlay: directory };
    } finally {
      await unlink(path);
    }
  }

  /**
   * Creates a file. A file system that refuses `O_DIRECT` can do so after it has created the file, so
   * the file is created without this flag.
   */
  async #create(path: string): Promise<void> {
    this.#handles.push(await open(path, NEW_FILE, 0o600));
  }

  async #openTwice(path: string, flag: number): Promise<Pick<NewOverlay, "writable" | "readable">> {
    const writable = await this.#open(path, constants.O_RDWR | flag);
    return { writable, readable: await this.#open(path, constants.O_RDONLY | flag) };
  }

  async #open(path: string, flags: number): Promise<{ fd: number }> {
    const handle = await open(path, flags, 0o600);
    this.#handles.push(handle);
    return this.#pass({ descriptor: handle.fd });
  }
}

/** Returns the disks for which the writes of the guest go to an overlay. */
function withOverlay(vm: Vm): DiskSpec[] {
  return (vm.spec.disks ?? []).filter(
    ({ overlay, temporary_overlay }) => overlay || temporary_overlay,
  );
}

/** Returns the overlays of a VM, including those that another fork has made layers. */
function overlaysOf(vm: Vm): Set<string> {
  const disks = vm.spec.disks ?? [];
  return new Set(disks.flatMap(({ overlay, layers }) => [overlay ?? [], layers ?? []].flat()));
}

function overlayPaths(overlays: Record<string, NewOverlay> | undefined): string[] {
  return Object.values(overlays ?? {}).flatMap(({ overlay }) => overlay ?? []);
}

function socketsOf(child: Child): string[] {
  return [child.socket, ...(child.vsock === undefined ? [] : [child.vsock])];
}

async function exists(path: string): Promise<boolean> {
  return (await ignoreFailure(lstat(path))) !== undefined;
}

async function hasContent(path: string): Promise<boolean> {
  const status = await ignoreFailure(lstat(path));
  return status?.isFile() === true && status.size > 0;
}

/** Returns whether a path is a socket on which no process listens. */
async function isAbandoned(path: string): Promise<boolean> {
  const status = await ignoreFailure(lstat(path));
  if (!status?.isSocket()) {
    return false;
  }
  try {
    (await connectOnce(path)).destroy();
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ECONNREFUSED";
  }
}

async function removeAll(paths: readonly string[]): Promise<void> {
  for (const path of paths) {
    await rm(path, { force: true });
  }
}

/** Returns the result of an operation, or undefined if it failed. */
async function ignoreFailure<T>(operation: Promise<T>): Promise<T | undefined> {
  try {
    return await operation;
  } catch {
    return undefined;
  }
}
