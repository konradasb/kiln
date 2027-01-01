# Kiln for Go

A Go SDK for running virtual machines with [Kiln](../../README.md): start, snapshot, restore and
fork VMs, and run commands in their guests. It requires Go 1.25, depends only on the standard
library, and needs the `kiln` program on the host of the VMs, which runs Linux or
[macOS](../../docs/macos.md).

```bash
go get github.com/konradasb/kiln/sdk/go
```

Without a version, `go get` selects the latest one with a tag such as `sdk/go/v1.2.0`, or the latest
commit if there is no such tag. An SDK works with the same or a later version of `kiln`, so a commit
after the latest release can need a `kiln` that is not released yet. To get the SDK of a release,
append `@` and the commit of the [release](https://github.com/konradasb/kiln/releases).

```go
vmm, err := kiln.Launch(ctx, exec.Command("kiln"), "/run/web.sock")
if err != nil {
	return err
}
_, err = vmm.Run(ctx, kiln.Spec{
	Name:      "web",
	Boot:      kiln.Boot{Kernel: "/images/vmlinux"},
	Memory:    kiln.Memory{Size: 512 * kiln.MiB},
	Disks:     []kiln.Disk{{Path: "/images/web.ext4", Overlay: "/images/web.overlay"}},
	Vsock:     &kiln.Vsock{Socket: "/run/web.vsock"},
	Lifecycle: kiln.Lifecycle{Forkable: true},
})
if err != nil {
	return err
}

// The guest runs kiln-agent.
output, err := kiln.NewAgent("/run/web.vsock").Command("uname", "-r").Output(ctx)

// The clone continues from the same moment.
forks, err := vmm.Fork(ctx, "web", []kiln.Child{
	{Name: "web-1", Socket: "/run/web-1.sock", VsockSocket: "/run/web-1.vsock"},
})
```

`LaunchInJail` works like `Launch`, but jails the VM process: it has no privileges and can see only
one directory of the host.

`NewRemoteClient` controls a VM on another host, over mutual TLS. Its method `Agent` runs commands
in the guest. `NewRemoteClientWithToken` does the same with VMs behind a gateway that identifies its
clients by access tokens. See [remote access](../../docs/remote-access.md). `Client.Migrate` moves a
running VM to such a host.

`Agent.Dial` connects to a TCP server in the guest, which needs no network card. Use it as the
`DialContext` of an `http.Transport`.

If your snapshot memory is stored off the host, for example in object storage,
[memoryserver](memoryserver) serves it to a VM on demand, as the guest accesses it. You write the
function that fetches one chunk. [diskserver](diskserver) does the same for disk images, and shares
each fetched piece between the VMs of a host.

See also:

- [Guide](../../docs/sdk/README.md): the main tasks, with code
- [Reference](../../docs/sdk/go.md): all types and functions, also from `go doc`
- [example_test.go](example_test.go): examples
- [CI runner](../../examples/ci-runner): an application that runs CI jobs in forks of a prepared VM
- [Kiln's documentation](../../docs/README.md)
- [errors.md](../../docs/errors.md): every error code
- [guest-agent.md](../../docs/guest-agent.md): how to install the agent in a guest
