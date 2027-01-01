/** The children of a VM, and the result of a fork. */

import type { Client } from "./client.js";
import type { HostProcess, Vm } from "./documents.js";
import type { ProblemError } from "./errors.js";

/** A new overlay for a disk. It receives what the guest writes after the fork. */
export type Overlay =
  | {
      /** The path of a file that does not exist yet. */
      path: string;
    }
  | {
      /** The directory for an unnamed file, which is deleted with the VM. */
      temporaryDirectory: string;
    };

/**
 * The network that a network card of a child is connected to.
 *
 * The guest keeps its addresses, so this must be another network than that of its parent.
 */
export type ChildNetwork = (
  | {
      /** A tap device in the network namespace of this program. */
      tap: string;
    }
  | {
      /**
       * The descriptor of an open tap device with a header of 12 bytes before each frame, such as
       * one from another namespace. If the parent has a `user` network, this is a stream socket that
       * is connected to passt, with an MTU of 65520.
       */
      device: number;
      /** The descriptors of its other queues, if the network card has several `queues`. */
      otherQueues?: number[];
      /**
       * The descriptors of open files of `/dev/vhost-net`, one for each queue, if the network card
       * has `vhost`. Without them, Kiln serves the card of a child itself. For a device in `tap`,
       * the fork opens these files.
       *
       * Such a file keeps the memory of the child allocated, so close it after the fork, and use it
       * for only one VM.
       */
      vhost?: number[];
      /** The MTU of the device, in bytes. It is the same as that of the parent. */
      mtu: number;
      /** The name of the device, if the VM can open it again. */
      tap?: string;
    }
  | {
      /**
       * A new network with the backend of the parent's card, `automatic` or `user`. The program
       * `kiln` creates it, and needs the same privileges as for the parent.
       */
      create: true;
    }
) & {
  /** The address at which the host reaches the guest there, if there is one. */
  address?: string;
  /**
   * The descriptor of a file that stays open for as long as the child has the network, such as the
   * socket that owns the packet rules of the host.
   */
  rules?: number;
  /** The ports of the host that passt forwards to the guest of the child. */
  ports?: string[];
};

/** A VM that {@link Client.fork} creates. */
export interface Child {
  /** Its name. */
  name: string;
  /**
   * Where its process serves the API.
   *
   * The fork creates this socket, and removes it again if the child does not exist in the end. After
   * that the caller removes it.
   */
  socket: string;
  /**
   * Where programs on the host connect to reach its guest.
   *
   * This is required if the parent has vsock. It is created and removed like `socket`.
   */
  vsock?: string;
  /** The vsock CID of its guest, which is random by default. */
  cid?: number;
  /** The networks of its network cards, by their IDs: all that its parent has. */
  networks?: Record<string, ChildNetwork>;
  /**
   * Its overlays, by the IDs of the disks.
   *
   * By default an overlay has the kind of the parent's: an unnamed file in the same directory, or a
   * file beside the old one, such as `web.overlay.1`. This program must be able to read the old one,
   * and checks that the file is an overlay, because the process of the parent reports the path. If
   * you do not trust its guest, name the new overlays yourself.
   */
  disks?: Record<string, Overlay>;
  /** The metadata of its guest, which is that of the parent by default. */
  metadata?: Record<string, unknown>;
  /** The descriptor of its standard input, which is that of the parent by default. */
  stdin?: number;
  /**
   * The descriptor of its standard output, which is that of the parent by default. The console output
   * of the guest goes there, unless the parent has no console.
   */
  stdout?: number;
  /** The descriptor of its standard error, where Kiln logs. It is that of the parent by default. */
  stderr?: number;
  /** How much of the newest output `stdout` keeps, such as `4MiB`, if it is a file. */
  keepOutput?: string;
}

/** A child after the fork. */
export interface ForkedChild {
  /** Its name. */
  name: string;
  /** The client for its process. The first request waits until the VM is there. */
  client: Client;
  /** Its process, if it has one. */
  process?: HostProcess;
  /** Why the host refused a process, if it did. The VM does not exist then. */
  error?: ProblemError;
}

/** The result of a fork. */
export interface Forks {
  /** The parent after the fork. Its disks have new overlays if its guest had written to them. */
  vm: Vm;
  /** The children, in the order of the request. */
  children: ForkedChild[];
}
