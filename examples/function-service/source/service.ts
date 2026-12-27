/** The service: the deployment of all functions, the server, and the removal of all VMs. */

import { once } from "node:events";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { deploy, type Machine } from "./deployment.ts";
import { createGateway } from "./gateway.ts";
import { InstancePool, type PoolLimits } from "./instance-pool.ts";
import { VmInstance } from "./vm-instance.ts";

/** The configuration of the service. */
export interface ServiceOptions {
  machine: Machine;
  limits: PoolLimits;
  /** The directory with a directory for each function. */
  functions: string;
  /** The address to listen on. */
  address: string;
  /** The TCP port to listen on, or 0 for an unused one. */
  port: number;
  /** The time limit for a request, in milliseconds. */
  requestLimitMs: number;
}

/** Runs the service until the signal, and then waits for the requests in progress. */
export async function runService(
  options: ServiceOptions,
  signal: AbortSignal,
  onListening: (address: AddressInfo) => void,
): Promise<void> {
  const { machine, limits, functions, requestLimitMs } = options;
  const directory = await mkdtemp(join(tmpdir(), "function-service-"));
  try {
    const snapshots = new Map<string, string>();
    for (const entry of await readdir(functions, { withFileTypes: true })) {
      if (entry.isDirectory()) {
        const source = join(functions, entry.name);
        snapshots.set(entry.name, await deploy(machine, entry.name, source, directory, signal));
      }
    }
    let count = 0;
    const start = (functionName: string) => {
      const snapshot = snapshots.get(functionName) ?? "";
      const name = `${functionName}-${count++}`;
      return VmInstance.restore({ command: machine.command, snapshot, directory, name });
    };
    const pool = new InstancePool(start, limits, console.error);
    const names = new Set(snapshots.keys());
    const server = createGateway(names, pool, requestLimitMs, console.error);
    try {
      server.listen(options.port, options.address);
      await once(server, "listening", { signal });
      onListening(server.address() as AddressInfo);
      await once(signal, "abort");
    } finally {
      await new Promise((resolve) => server.close(resolve));
      await pool.close();
    }
  } finally {
    await rm(directory, { recursive: true });
  }
}
