/** The deployment of a function, which results in a snapshot of a VM with its running server. */

import { once } from "node:events";
import { request } from "node:http";
import { join } from "node:path";
import { finished } from "node:stream/promises";

import { launch } from "kiln-vmm";

import { FUNCTION_PORT, VmInstance } from "./vm-instance.ts";

/** The time limit for the boot of the guest and the start of the function. */
const START_LIMIT_MS = 120_000;

/**
 * Starts the server without a connection to the agent, because connections do not survive the
 * snapshot, and waits up to a minute until it listens. The guest is then idle for a second, so that
 * work that the kernel has postponed is not repeated in each instance.
 */
const START_SERVER = `
setsid /srv/function/start </dev/null >/tmp/function.log 2>&1 &
tries=0
until nc -z 127.0.0.1 ${FUNCTION_PORT}; do
  tries=$((tries + 1))
  if [ $tries = 600 ]; then
    echo "nothing listens on port ${FUNCTION_PORT}" >&2
    tail -n 20 /tmp/function.log >&2
    exit 1
  fi
  sleep 0.1
done
sync
sleep 1
`;

/** The files and the size of the VMs. */
export interface Machine {
  /** The program `kiln`, with arguments that precede the command. */
  command: readonly string[];
  /** The guest kernel. */
  kernel: string;
  /** The root file system, with `kiln-agent`. No VM writes to it. */
  image: string;
  /** Arguments for the kernel in addition to those of Kiln. */
  kernelArguments?: string;
  /** The memory of each VM, such as `256MiB`. */
  memory: string;
}

/**
 * Boots a VM, starts the function in it, and returns the directory of its snapshot.
 *
 * `source` is the directory of the function, whose program `start` starts the server. `directory` is
 * for the files of all VMs, which must not be removed before the last VM has ended.
 */
export async function deploy(
  machine: Machine,
  functionName: string,
  source: string,
  directory: string,
  signal: AbortSignal,
): Promise<string> {
  const snapshot = join(directory, `${functionName}.snapshot`);
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(START_LIMIT_MS)]);
  try {
    await createSnapshot(machine, source, directory, functionName, snapshot, deadline);
    await recordFirstRequest(machine, functionName, directory, snapshot, deadline);
  } catch (error) {
    signal.throwIfAborted();
    throw new Error(`cannot deploy the function ${functionName}`, { cause: error });
  }
  return snapshot;
}

async function createSnapshot(
  machine: Machine,
  source: string,
  directory: string,
  functionName: string,
  snapshot: string,
  signal: AbortSignal,
): Promise<void> {
  const name = `${functionName}-build`;
  // In a session of its own, a VM does not receive the SIGINT of a terminal. The service ends its VMs
  // itself.
  const options = { command: machine.command, detached: true };
  const vmm = await launch(join(directory, `${name}.sock`), options);
  try {
    await vmm.run(
      {
        name,
        boot: { kernel: machine.kernel, extra_arguments: machine.kernelArguments },
        memory: { size: machine.memory },
        // Each instance reads what this VM has written from the snapshot, and has an unnamed file
        // of its own in this directory for its writes.
        disks: [{ path: machine.image, temporary_overlay: directory }],
        // There is no network card, so the functions have no network.
        vsock: { socket: join(directory, `${name}.vsock`) },
        serial: { output: "none" },
      },
      { signal },
    );
    const agent = vmm.agent(name, { patienceMs: START_LIMIT_MS });
    await agent.run(["mkdir", "-p", "/srv"], { check: true, signal });
    await agent.copyIn(source, "/srv/function", { signal });
    await agent.run(["sh", "-c", START_SERVER], { check: true, signal });
    await vmm.snapshot(name, snapshot, { signal });
  } finally {
    await vmm.kill();
  }
}

/**
 * Sends a request to a first instance, and records which memory it has needed. Kiln loads this
 * memory in advance for all later instances.
 */
async function recordFirstRequest(
  machine: Machine,
  functionName: string,
  directory: string,
  snapshot: string,
  signal: AbortSignal,
): Promise<void> {
  const name = `${functionName}-first`;
  const files = { command: machine.command, snapshot, directory, name };
  const instance = await VmInstance.restore(files, signal);
  try {
    const connection = await instance.connect(signal);
    const outgoing = request({ createConnection: () => connection, path: "/", signal }).end();
    const [incoming] = await once(outgoing, "response");
    await finished(incoming.resume());
    await instance.process.recordWorkingSet(name, snapshot, { signal });
  } finally {
    await instance.end();
  }
}
