# SDK guide

Kiln has SDKs for Python, Go, TypeScript and Rust. They have the same structure, so this guide shows
each task in the first three languages. A test runs this code with real guests before each release.
For complete applications, see the [examples](../../examples/README.md).

| Language | Package | Reference | Requirements |
|---|---|---|---|
| Python | [sdk/python](../../sdk/python/README.md) | [python.md](python.md) | Python 3.11 |
| Go | [sdk/go](../../sdk/go/README.md) | [go.md](go.md) | Go 1.25 |
| TypeScript | [sdk/typescript](../../sdk/typescript/README.md) | [typescript.md](typescript.md) | Node.js 22.2 |
| Rust | [crates/kiln-sdk](../../crates/kiln-sdk/README.md) | `cargo doc -p kiln-sdk --open` | |

The SDKs for Python, Go and TypeScript have no dependencies. They start the program `kiln`, which
must be in `PATH`, and send requests to its [API](../api.md).

## Terms

- **Process:** each VM has its own `kiln` process. The process serves the API on a Unix socket, and
  ends when its VM is deleted.
- **Client:** sends requests to one process, on this host or on another one.
- **Spec:** the description of a VM, with the same fields as a [spec file](../INTERFACE.md).
- **Agent:** the program `kiln-agent` in the guest, which runs commands and copies files. Your image
  must [start it](../guest-agent.md). The guest of the [quick start](../../README.md#quick-start)
  already does.

In the examples, `images` is the directory with the kernel and the root file system, and `run` is a
directory for sockets and other files of the running VMs. All paths are absolute.

## Start a VM

A temporary overlay receives the writes of the guest, so many VMs can share one image. Only a VM
with `forkable` can be [cloned](#clone-a-running-vm).

<!-- guide: spec start -->
<details open><summary>Python</summary>

```python
spec = kiln.VmSpec(
    name="web",
    boot=kiln.BootSpec(kernel=f"{images}/vmlinux"),
    memory=kiln.MemorySpec(size="512MiB"),
    # The writes of the guest go to an unnamed file in this directory.
    disks=[kiln.DiskSpec(path=f"{images}/rootfs.ext4", temporary_overlay=run)],
    vsock=kiln.VsockSpec(socket=f"{run}/web.vsock"),
    lifecycle=kiln.LifecycleSpec(forkable=True),
)

vmm = kiln.launch(f"{run}/web.sock")
vmm.run(spec)
```

</details>
<details><summary>Go</summary>

```go
spec := kiln.Spec{
	Name:   "web",
	Boot:   kiln.Boot{Kernel: images + "/vmlinux"},
	Memory: kiln.Memory{Size: 512 * kiln.MiB},
	// The writes of the guest go to an unnamed file in the directory run.
	Disks:     []kiln.Disk{{Path: images + "/rootfs.ext4", TemporaryOverlay: run}},
	Vsock:     &kiln.Vsock{Socket: run + "/web.vsock"},
	Lifecycle: kiln.Lifecycle{Forkable: true},
}

vmm, err := kiln.Launch(ctx, exec.Command("kiln"), run+"/web.sock")
if err != nil {
	return nil, err
}
if _, err := vmm.Run(ctx, spec); err != nil {
	return nil, err
}
```

</details>
<details><summary>TypeScript</summary>

```ts
const spec: VmSpec = {
  name: "web",
  boot: { kernel: `${images}/vmlinux` },
  memory: { size: "512MiB" },
  // The writes of the guest go to an unnamed file in the directory `run`.
  disks: [{ path: `${images}/rootfs.ext4`, temporary_overlay: run }],
  vsock: { socket: `${run}/web.vsock` },
  lifecycle: { forkable: true },
};

const vmm = await launch(`${run}/web.sock`);
await vmm.run(spec);
```

</details>
<!-- end -->

The guest is still booting when the call returns. The first request to the agent waits for it.

## Run commands in the guest

<!-- guide: commands -->
<details open><summary>Python</summary>

```python
agent = vmm.agent("web")
release = agent.run(["uname", "-r"], text=True, check=True).stdout

agent.copy_in(f"{run}/job.sh", "/tmp/job.sh")
agent.run(["sh", "/tmp/job.sh"], check=True, timeout=60)
agent.copy_out("/tmp/result", f"{run}/result")
```

</details>
<details><summary>Go</summary>

```go
agent := vmm.Agent("web")
release, err := agent.Command("uname", "-r").Output(ctx)
if err != nil {
	return "", err
}

if err := agent.CopyIn(ctx, run+"/job.sh", "/tmp/job.sh"); err != nil {
	return "", err
}
if err := agent.Command("sh", "/tmp/job.sh").Run(ctx); err != nil {
	return "", err
}
if err := agent.CopyOut(ctx, "/tmp/result", run+"/result"); err != nil {
	return "", err
}
```

</details>
<details><summary>TypeScript</summary>

```ts
const agent = vmm.agent("web");
const { stdout } = await agent.run(["uname", "-r"], { check: true });

await agent.copyIn(`${run}/job.sh`, "/tmp/job.sh");
const signal = AbortSignal.timeout(60_000);
await agent.run(["sh", "/tmp/job.sh"], { check: true, signal });
await agent.copyOut("/tmp/result", `${run}/result`);
```

</details>
<!-- end -->

The interface is that of the standard library: `subprocess.run` in Python, `exec.Cmd` in Go, and
`execFile` in TypeScript. Input, environment variables, signals and terminals are supported too.

The agent also writes a file whose content is in memory: `agent.write_file(path, content)` in
Python, `agent.WriteFile(ctx, path, content, 0o644)` in Go, and `await agent.writeFile(path,
content)` in TypeScript. To read a file, run `cat`.

The agent also connects to TCP servers in the guest, which needs no network card:
`agent.connect(8080)` in Python, `agent.Dial(ctx, 8080)` in Go, and `await agent.connect(8080)` in
TypeScript. The result is a stream that the HTTP client of the standard library can use
([details](../guest-agent.md#tcp-ports-of-the-guest)).

The guest is untrusted. Set a time limit for each command and a [maximum
size](../guest-agent.md#size-limits) for each copy from the guest, and check the content of the
copied files. If the output of a command exceeds 16 MiB, the functions above return an error. Set a
higher maximum, or read the output as a stream.

## Save and restore a VM

A snapshot contains the memory and the devices, so a restored guest continues where the original one
was. It does not boot again. Each VM needs its own name and sockets, which the overrides specify:

<!-- guide: snapshot -->
<details open><summary>Python</summary>

```python
vmm.snapshot("web", f"{run}/warm")

copy = kiln.launch(f"{run}/copy.sock")
vsock = kiln.VsockOverrides(socket=f"{run}/copy.vsock")
copy.restore(f"{run}/warm", overrides=kiln.SpecOverrides(name="copy", vsock=vsock))
```

</details>
<details><summary>Go</summary>

```go
if _, err := vmm.Snapshot(ctx, "web", run+"/warm"); err != nil {
	return nil, err
}

copied, err := kiln.Launch(ctx, exec.Command("kiln"), run+"/copy.sock")
if err != nil {
	return nil, err
}
_, err = copied.Restore(ctx, run+"/warm", kiln.WithOverrides(kiln.Overrides{
	Name:  "copy",
	Vsock: &kiln.VsockOverrides{Socket: run + "/copy.vsock"},
}))
if err != nil {
	return nil, err
}
```

</details>
<details><summary>TypeScript</summary>

```ts
await vmm.snapshot("web", `${run}/warm`);

const copy = await launch(`${run}/copy.sock`);
const overrides = { name: "copy", vsock: { socket: `${run}/copy.vsock` } };
await copy.restore(`${run}/warm`, { overrides });
```

</details>
<!-- end -->

A restored VM loads its memory from the snapshot on demand, so the directory must stay unchanged
during its lifetime. [Snapshots](../snapshots.md) describes incremental snapshots, streams and
memory servers.

## Clone a running VM

A fork creates clones of a running VM without a snapshot on disk. Each clone has its own process,
and continues from the same moment as the original VM:

<!-- guide: fork -->
<details open><summary>Python</summary>

```python
names = ["job-1", "job-2", "job-3"]
children = [kiln.Child(n, f"{run}/{n}.sock", vsock=f"{run}/{n}.vsock") for n in names]
for child in vmm.fork("web", children).children:
    if child.error is not None:
        raise child.error
    result = child.client.agent(child.name).run(["cat", "/tmp/result"], text=True)
    outputs.append(result.stdout)
    child.client.delete(child.name)
```

</details>
<details><summary>Go</summary>

```go
var children []kiln.Child
for _, name := range []string{"job-1", "job-2", "job-3"} {
	children = append(children, kiln.Child{
		Name: name, Socket: run + "/" + name + ".sock", VsockSocket: run + "/" + name + ".vsock",
	})
}
forks, err := vmm.Fork(ctx, "web", children)
if err != nil {
	return nil, err
}
for _, child := range forks.Children {
	if child.Err != nil {
		return nil, child.Err
	}
	output, err := child.Agent(child.Name).Command("cat", "/tmp/result").Output(ctx)
	if err != nil {
		return nil, err
	}
	outputs = append(outputs, string(output))
	if err := child.Delete(ctx, child.Name); err != nil {
		return nil, err
	}
}
```

</details>
<details><summary>TypeScript</summary>

```ts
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
```

</details>
<!-- end -->

If the host cannot create one of the clones, the others exist, and the result contains the error.
[Forks](../forks.md) describes networks, and disks that are not temporary.

## Handle errors

Each error of Kiln has a stable [code](../errors.md), a description, and in many cases a fix.
Compare the code, not the message:

<!-- guide: errors -->
<details open><summary>Python</summary>

```python
try:
    vmm.vm("other")
except kiln.ProblemError as error:
    if error.code != kiln.ErrorCode.VM_NOT_FOUND:
        raise
    message = f"{error.problem.title}: {error.problem.detail}"
```

</details>
<details><summary>Go</summary>

```go
_, err := vmm.VM(ctx, "other")
if !errors.Is(err, kiln.ErrVMNotFound) {
	return "", err
}
var problem *kiln.Error
if errors.As(err, &problem) {
	message = problem.Title + ": " + problem.Detail
}
```

</details>
<details><summary>TypeScript</summary>

```ts
try {
  await vmm.vm("other");
} catch (error) {
  if (!(error instanceof ProblemError && error.code === ErrorCode.VmNotFound)) throw error;
  message = `${error.problem.title}: ${error.problem.detail}`;
}
```

</details>
<!-- end -->

If a connection ends early, the SDKs report another type of error, because the operation may or may
not have taken effect. Request the state of the VM to find out.

## Use a VM on another host

`kiln expose` serves the API of a process over mutual TLS ([remote access](../remote-access.md)). A
client for another host has the same methods as a local one. This example moves the running VM to a
process on another host:

<!-- guide: migrate -->
<details open><summary>Python</summary>

```python
destination = kiln.Client.remote(
    address,
    kiln.Credentials(
        certificate=f"{credentials}/client.pem",
        key=f"{credentials}/client.key",
        host_authority=f"{credentials}/authority.pem",
    ),
)
vsock = kiln.VsockOverrides(socket=f"{run}/moved.vsock")
vmm.migrate("web", destination, overrides=kiln.SpecOverrides(vsock=vsock))
vmm.delete("web")
destination.agent("web").run(["cat", "/tmp/result"], check=True)
```

</details>
<details><summary>Go</summary>

```go
destination, err := kiln.NewRemoteClient(address, kiln.Credentials{
	Certificate:   credentials + "/client.pem",
	Key:           credentials + "/client.key",
	HostAuthority: credentials + "/authority.pem",
})
if err != nil {
	return nil, err
}
overrides := kiln.Overrides{Vsock: &kiln.VsockOverrides{Socket: run + "/moved.vsock"}}
if _, err := vmm.Migrate(ctx, "web", destination, kiln.WithOverrides(overrides)); err != nil {
	return nil, err
}
if err := vmm.Delete(ctx, "web"); err != nil {
	return nil, err
}
if err := destination.Agent("web").Command("cat", "/tmp/result").Run(ctx); err != nil {
	return nil, err
}
```

</details>
<details><summary>TypeScript</summary>

```ts
const destination = await Client.remote(address, {
  certificate: `${credentials}/client.pem`,
  key: `${credentials}/client.key`,
  hostAuthority: `${credentials}/authority.pem`,
});
const overrides = { vsock: { socket: `${run}/moved.vsock` } };
await vmm.migrate("web", destination, { overrides });
await vmm.delete("web");
await destination.agent("web").run(["cat", "/tmp/result"], { check: true });
```

</details>
<!-- end -->

The guest continues to run during the migration, except for a short pause at the end. If the
migration fails, it continues at the source. [Migration](../migration.md) lists the requirements for
disks, networks and processors.

## Further tasks

| Task | Python | Go | TypeScript |
|---|---|---|---|
| Run the VM process in a [jail](../jail.md) | [`launch_in_jail`](python.md#launch_in_jail) | [`LaunchInJail`](go.md#kiln.LaunchInJail) | [`launchInJail`](typescript.md#launchinjail) |
| Pause and resume | [`Client.pause`](python.md#Client.pause) | [`Client.Pause`](go.md#kiln.Client.Pause) | [`Client.pause`](typescript.md#pause) |
| Change limits and memory of a running VM | [`Client.update`](python.md#Client.update) | [`Client.Update`](go.md#kiln.Client.Update) | [`Client.update`](typescript.md#update) |
| Add a disk ([hotplug](../hotplug.md)) | [`Client.add_disk`](python.md#Client.add_disk) | [`Client.AddDisk`](go.md#kiln.Client.AddDisk) | [`Client.addDisk`](typescript.md#adddisk) |
| Follow state changes | [`Client.events`](python.md#Client.events) | [`Client.Events`](go.md#kiln.Client.Events) | [`Client.events`](typescript.md#events) |
| Use the serial console | [`Client.console`](python.md#Client.console) | [`Client.Console`](go.md#kiln.Client.Console) | [`Client.console`](typescript.md#console) |
| Connect a [debugger](../debugging.md) to the guest kernel | [`Client.debugger`](python.md#Client.debugger) | [`Client.Debugger`](go.md#kiln.Client.Debugger) | [`Client.debugger`](typescript.md#debugger) |
| Connect to a program in the guest over [vsock](../vsock.md) | [`connect_to_guest`](python.md#connect_to_guest) | [`DialGuest`](go.md#kiln.DialGuest) | [`connectToGuest`](typescript.md#connecttoguest-1) |
| Read the [metrics](../metrics.md) | [`Client.metrics`](python.md#Client.metrics) | [`Client.Metrics`](go.md#kiln.Client.Metrics) | [`Client.metrics`](typescript.md#metrics) |
