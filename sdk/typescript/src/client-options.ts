/** The options of the client's methods. */

import type { LayerServerSpec, MemoryLoad, SavedClock, SpecOverrides } from "./documents.js";
import type { Overlay } from "./forks.js";

/** The options of a {@link Client}. */
export interface ClientOptions {
  /**
   * How long each request may take, in milliseconds. By default there is no limit.
   *
   * After that the request rejects with a `DOMException` named `TimeoutError`. Kiln may have handled
   * it all the same.
   */
  timeoutMs?: number;
  /**
   * The `kiln` program, with arguments that precede the command. The default is `["kiln"]`.
   *
   * The client runs `kiln relay` for requests with open files, which Node.js cannot send itself.
   */
  command?: readonly string[];
}

/** The options of every request. */
export interface RequestOptions {
  /** Ends the request. It rejects with the reason of the signal. */
  signal?: AbortSignal;
}

/** A network that the program `kiln` creates outside the process of the VM. */
export interface NewAutomaticNetwork {
  /** The program needs the privileges for a network with the backend `automatic`. */
  create: true;
  /**
   * The number of queue pairs, which must equal that of the network card. The default is that of the
   * spec, or 1 for a restore.
   */
  queues?: number;
}

/** The options of {@link Client.create} and {@link Client.run}. */
export interface CreateOptions extends RequestOptions {
  /**
   * New networks for network cards with the backend `automatic`, keyed by the ID of the card. A Kiln
   * process in a jail cannot create such a network itself.
   */
  networks?: Readonly<Record<string, NewAutomaticNetwork>>;
}

/** The options of {@link Client.restore}. */
export interface RestoreOptions extends CreateOptions {
  /**
   * The directories of the snapshots that an incremental snapshot builds on, up to a full one, in any
   * order. `/dev/fd/N` is an open directory of this process.
   */
  parents?: readonly string[];
  /**
   * Open files of this process in place of files of the snapshot and its parents, for example if
   * the user of the Kiln process cannot read these. Each key is the path of a file in one of the
   * directories, such as `/snapshots/web/memory`, and each value is an open file, such as
   * `/dev/fd/5`. The files must be regular ones that are open for reading only. Kiln opens all
   * other files of the snapshots by their paths.
   */
  files?: Readonly<Record<string, string>>;
  /** The resources of the host that differ from those of the saved VM. */
  overrides?: SpecOverrides;
  /**
   * When the memory is read. With `lazy`, the default, the guest runs at once, and the snapshot must
   * not change for as long as the VM exists.
   */
  load?: MemoryLoad;
  /**
   * The socket of a memory server, which supplies the memory. `/dev/fd/N` is an open connection of
   * this process to the server. The directory then needs only the file `state`.
   */
  memoryServer?: string;
  /**
   * How long the memory server may take to supply memory that the guest waits for, in milliseconds.
   * The VM ends after that. The default is a minute.
   */
  memoryTimeoutMs?: number;
  /**
   * A disk server, from which the disks in the snapshot and its parents are read on demand. The
   * directories then need not contain the files of the disks. The file of the disk `root` in the
   * snapshot `ID` is the image `ID/disk-root`. The VM and its later snapshots need these images as
   * long as they exist.
   */
  diskServer?: LayerServerSpec;
  /** Whether time has passed for the guest since the snapshot. The default is `catch-up`. */
  clock?: SavedClock;
  /** Whether the VM stays paused until {@link Client.resume}. */
  paused?: boolean;
}

/** The options of {@link Client.snapshot} and {@link Client.streamSnapshot}. */
export interface SnapshotOptions extends RequestOptions {
  /**
   * The ID of the last snapshot of the VM, or of the one that it was restored from. The new snapshot
   * contains only the changes since then. This requires `memory.track_changes` in the spec.
   */
  changesSince?: string;
  /**
   * Whether to include what the guest wrote to all disks with an overlay, so that the VM can be
   * restored while this one continues. By default only disks with a temporary overlay are included.
   */
  withDisks?: boolean;
}

/** The options of {@link Client.events}. */
export interface EventsOptions extends RequestOptions {
  /** The ID of an event. Only later events are returned. */
  after?: number;
}

/** The options of {@link Client.migrate}. */
export interface MigrationOptions extends RequestOptions {
  /** The settings that differ at the destination, such as the paths of sockets. */
  overrides?: SpecOverrides;
  /**
   * The maximum pause of the guest for the memory and the copied overlays that remain at the end, in
   * milliseconds. If Kiln expects a longer pause, the migration fails. The default is 300.
   */
  maxPauseMs?: number;
  /**
   * The IDs of the disks whose persistent `overlay` is copied. The destination creates the files, which
   * must not exist there, and needs only the image and the layers of each disk. The files at the source
   * remain, and are outdated. Both hosts need a later version than Kiln 1.0.
   */
  copyOverlays?: readonly string[];
}

/** The options of {@link Client.fork}. */
export interface ForkOptions extends RequestOptions {
  /**
   * The new overlays of the VM itself, by the IDs of its disks. The old overlay becomes a layer that
   * all children read. The default for a disk is that of {@link Child.disks}.
   */
  overlays?: Record<string, Overlay>;
  /** Whether the children stay paused until {@link Client.resume}. */
  paused?: boolean;
}
