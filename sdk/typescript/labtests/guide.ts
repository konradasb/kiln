/**
 * The code of the guide in `docs/sdk/README.md`.
 *
 * `cargo xtask generate-sdk-reference` copies each part between the comments `guide:` and `end` to
 * the page. A test runs the functions in order.
 */

import { Client, ErrorCode, launch, ProblemError, type Process, type VmSpec } from "kiln-vmm";

export function describe(images: string, run: string): VmSpec {
  // guide: spec
  const spec: VmSpec = {
    name: "web",
    boot: { kernel: `${images}/vmlinux` },
    memory: { size: "512MiB" },
    // The writes of the guest go to an unnamed file in the directory `run`.
    disks: [{ path: `${images}/rootfs.ext4`, temporary_overlay: run }],
    vsock: { socket: `${run}/web.vsock` },
    lifecycle: { forkable: true },
  };
  // end
  return spec;
}

export async function start(run: string, spec: VmSpec): Promise<Process> {
  // guide: start
  const vmm = await launch(`${run}/web.sock`);
  await vmm.run(spec);
  // end
  return vmm;
}

export async function runCommands(run: string, vmm: Client): Promise<string> {
  // guide: commands
  const agent = vmm.agent("web");
  const { stdout } = await agent.run(["uname", "-r"], { check: true });

  await agent.copyIn(`${run}/job.sh`, "/tmp/job.sh");
  const signal = AbortSignal.timeout(60_000);
  await agent.run(["sh", "/tmp/job.sh"], { check: true, signal });
  await agent.copyOut("/tmp/result", `${run}/result`);
  // end
  return stdout;
}

export async function saveAndRestore(run: string, vmm: Client): Promise<Process> {
  // guide: snapshot
  await vmm.snapshot("web", `${run}/warm`);

  const copy = await launch(`${run}/copy.sock`);
  const overrides = { name: "copy", vsock: { socket: `${run}/copy.vsock` } };
  await copy.restore(`${run}/warm`, { overrides });
  // end
  return copy;
}

export async function fork(run: string, vmm: Client): Promise<string[]> {
  const outputs: string[] = [];
  // guide: fork
  const names = ["job-1", "job-2", "job-3"];
  const { children } = await vmm.fork(
    "web",
    names.map((name) => ({ name, socket: `${run}/${name}.sock`, vsock: `${run}/${name}.vsock` })),
  );
  for (const { name, client, error } of children) {
    if (error !== undefined) throw error;
    const { stdout } = await client.agent(name).run(["cat", "/tmp/result"]);
    outputs.push(stdout);
    await client.delete(name);
  }
  // end
  return outputs;
}

export async function handleErrors(vmm: Client): Promise<string> {
  let message = "";
  // guide: errors
  try {
    await vmm.vm("other");
  } catch (error) {
    if (!(error instanceof ProblemError && error.code === ErrorCode.VmNotFound)) throw error;
    message = `${error.problem.title}: ${error.problem.detail}`;
  }
  // end
  return message;
}

export async function migrate(
  run: string,
  credentials: string,
  address: string,
  vmm: Client,
): Promise<Client> {
  // guide: migrate
  const destination = await Client.remote(address, {
    certificate: `${credentials}/client.pem`,
    key: `${credentials}/client.key`,
    hostAuthority: `${credentials}/authority.pem`,
  });
  const overrides = { vsock: { socket: `${run}/moved.vsock` } };
  await vmm.migrate("web", destination, { overrides });
  await vmm.delete("web");
  await destination.agent("web").run(["cat", "/tmp/result"], { check: true });
  // end
  return destination;
}
