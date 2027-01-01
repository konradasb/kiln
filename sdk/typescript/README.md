# Kiln for TypeScript

Runs virtual machines with [Kiln](https://github.com/konradasb/kiln): start, snapshot, restore and
fork them, and run commands in their guests. The package requires Node.js 22.2 or later, has no
dependencies, and needs the `kiln` program on the host of the VMs, which runs Linux or
[macOS](../../docs/macos.md). It includes the type declarations, and also works from JavaScript.

Each [release](https://github.com/konradasb/kiln/releases) includes the package:

```bash
npm install ./kiln-vmm-VERSION.tgz
```

```ts
import { Agent, launch } from "kiln-vmm";

const vmm = await launch("/run/web.sock");
try {
  await vmm.run({
    name: "web",
    boot: { kernel: "/images/vmlinux" },
    memory: { size: "512MiB" },
    disks: [{ path: "/images/web.ext4", overlay: "/images/web.overlay" }],
    vsock: { socket: "/run/web.vsock" },
    lifecycle: { forkable: true },
  });

  // The guest runs kiln-agent.
  const agent = new Agent("/run/web.vsock");
  const { stdout } = await agent.run(["uname", "-r"], { check: true });
  console.log(stdout);

  // Clone the running VM. The clone continues from the same moment.
  const { children } = await vmm.fork("web", [
    { name: "web-1", socket: "/run/web-1.sock", vsock: "/run/web-1.vsock" },
  ]);
} finally {
  await vmm.kill();
}
```

- **`await using vmm = await launch(…)` replaces the `try` block.** It ends a process with its VM,
  or a command, at the end of the scope. The syntax requires Node.js 24, or a compiler such as
  `tsc`.
- **`launchInJail` is the jailed variant of `launch`.** The VM process has no privileges, and sees
  nothing of the host except one directory.
- **`Client.remote` controls a VM on another host,** over mutual TLS. With an access token instead of
  a certificate, it does the same with VMs behind a gateway. The method `agent` of the client runs
  commands in the guest. See
  [remote access](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md).
- **`Agent.connect` connects to a TCP server in the guest,** which needs no network card. The result is
  a `Duplex` stream for the option `createConnection` of `node:http`.
- **`Client.migrate` moves a running VM** to another process or host.
- **Every call accepts an `AbortSignal`,** such as `{ signal: AbortSignal.timeout(5000) }`. An
  aborted fork leaves no child behind, and an aborted command ends in the guest.
- **Documents have the field names of the API,** such as `read_only`, so a spec file in JSON is a
  `VmSpec`. The options and methods of the package are in camel case.
- **Every failure of Kiln is a `ProblemError`** with a stable `code`, such as
  `ErrorCode.VmNotFound`.

Node.js cannot send open files over a Unix socket. Snapshots, forks, and specs with paths such as
`/dev/fd/5` therefore go through the command `kiln relay`, which the package starts by itself. Set
the option `command` if `kiln` is not in `PATH`.

The [examples](examples) are complete programs. The following documents are in the Kiln repository:

- [Guide](https://github.com/konradasb/kiln/blob/main/docs/sdk/README.md): the main tasks, with
  code.
- [Reference](https://github.com/konradasb/kiln/blob/main/docs/sdk/typescript.md): all classes,
  interfaces and functions.
- [Function service](https://github.com/konradasb/kiln/blob/main/examples/function-service/README.md):
  an application that restores functions from snapshots on demand.
- [Kiln's documentation](https://github.com/konradasb/kiln/blob/main/docs/README.md)
- [errors.md](https://github.com/konradasb/kiln/blob/main/docs/errors.md): every error code.
- [guest-agent.md](https://github.com/konradasb/kiln/blob/main/docs/guest-agent.md): how to install
  the agent in a guest.

## Development

`npm run generate` generates `src/documents.ts` and `src/shapes.ts` from `docs/openapi.json`. Run it
after any API change. `cargo xtask generate-sdk-reference` generates the reference. `npm run lint`
and `npm test` are the checks, which `cargo xtask check` also runs. `cargo xtask test` runs
`labtests` with real guests.
