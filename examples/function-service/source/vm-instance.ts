/** An instance of a function: a VM that is restored from the snapshot of the function. */

import { rm } from "node:fs/promises";
import { join } from "node:path";

import { Agent, type GuestConnection, launch, type Process } from "kiln-vmm";

import type { Instance } from "./instance-pool.ts";

/** The TCP port in the guest on which each function serves HTTP. */
export const FUNCTION_PORT = 8080;

/** The files for an instance. */
export interface InstanceFiles {
  /** The program `kiln`, with arguments that precede the command. */
  command: readonly string[];
  /** The directory of the snapshot. */
  snapshot: string;
  /** The directory for the sockets of the VM. */
  directory: string;
  /** The name of the VM, which no other VM in the directory has. */
  name: string;
}

/** A restored VM, in which the server of the function is already running. */
export class VmInstance implements Instance {
  /** The process of the VM. */
  readonly process: Process;
  /** The name of the VM. */
  readonly name: string;
  readonly #agent: Agent;
  readonly #sockets: readonly string[];

  private constructor(process: Process, name: string, vsock: string) {
    this.process = process;
    this.name = name;
    this.#agent = new Agent(vsock);
    this.#sockets = [process.socket, vsock];
  }

  /** Restores a VM from a snapshot. */
  static async restore(files: InstanceFiles, signal?: AbortSignal): Promise<VmInstance> {
    const { command, snapshot, directory, name } = files;
    const process = await launch(join(directory, `${name}.sock`), { command, detached: true });
    const vsock = join(directory, `${name}.vsock`);
    const instance = new VmInstance(process, name, vsock);
    try {
      const overrides = { name, vsock: { socket: vsock } };
      await process.restore(snapshot, { overrides, signal });
      return instance;
    } catch (error) {
      await instance.end();
      throw error;
    }
  }

  /**
   * Connects to the server of the function. The VM has no network, so the connection goes through
   * the guest agent.
   */
  connect(signal?: AbortSignal): Promise<GuestConnection> {
    return this.#agent.connect(FUNCTION_PORT, { signal });
  }

  async end(): Promise<void> {
    await this.process.kill();
    await Promise.all(this.#sockets.map((socket) => rm(socket, { force: true })));
  }
}
