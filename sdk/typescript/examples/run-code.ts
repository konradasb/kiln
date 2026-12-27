/**
 * Runs a program in a VM of its own, and prints its output.
 *
 * The guest of the quick start of Kiln includes the necessary Python and `kiln-agent`. Node.js runs
 * TypeScript directly from version 22.18:
 *
 *     node run-code.ts guest/vmlinux guest/rootfs.ext4 'print(6 * 7)'
 */

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

import { Agent, launch } from "kiln-vmm";

const [kernel, image, code] = process.argv.slice(2);
if (kernel === undefined || image === undefined || code === undefined) {
  throw new Error("usage: node run-code.ts KERNEL IMAGE CODE");
}
const directory = await mkdtemp(join(tmpdir(), "run-code-"));
const vmm = await launch(join(directory, "api.sock"));
try {
  const vsock = join(directory, "vsock.sock");
  await vmm.run({
    boot: { kernel: resolve(kernel) },
    disks: [{ path: resolve(image), temporary_overlay: directory }],
    vsock: { socket: vsock },
    serial: { output: "none" },
  });
  const signal = AbortSignal.timeout(60_000);
  const agent = new Agent(vsock);
  await agent.writeFile("/tmp/program.py", code, { signal });
  const result = await agent.run(["python3", "/tmp/program.py"], { signal });
  process.stdout.write(result.stdout);
  process.stderr.write(result.stderr);
  process.exitCode = result.exitCode ?? 1;
} finally {
  await vmm.kill();
  await rm(directory, { recursive: true });
}
