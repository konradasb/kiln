/**
 * Forks a running VM, and runs another command in each child.
 *
 * The VM needs `lifecycle.forkable`, vsock and `kiln-agent`. All children begin with the same memory
 * and disks, and none sees the changes of another. Node.js runs TypeScript directly from
 * version 22.18:
 *
 *     node try-many.ts /run/web.sock web 'pytest -x' 'pytest --lf'
 */

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { Agent, Client } from "kiln-vmm";

const [socket, name, ...commands] = process.argv.slice(2);
if (socket === undefined || name === undefined) {
  throw new Error("usage: node try-many.ts SOCKET VM COMMAND...");
}
const directory = await mkdtemp(join(tmpdir(), "try-many-"));
try {
  const attempts = commands.map((command, number) => ({
    command,
    name: `${name}-try-${number}`,
    socket: join(directory, `${number}.sock`),
    vsock: join(directory, `${number}.vsock`),
  }));
  const { children } = await new Client(socket).fork(name, attempts);
  await Promise.all(
    attempts.map(async ({ command, vsock }, number) => {
      const child = children[number];
      if (child === undefined || child.error !== undefined) {
        console.log(`${command}: no VM: ${child?.error?.message}`);
        return;
      }
      try {
        const { exitCode } = await new Agent(vsock).run(["sh", "-c", command]);
        console.log(`${command}: ${exitCode === 0 ? "succeeded" : `failed with ${exitCode}`}`);
      } finally {
        await child.client.delete(child.name);
      }
    }),
  );
} finally {
  await rm(directory, { recursive: true });
}
