# Kiln for Python

Runs virtual machines with [Kiln](https://github.com/konradasb/kiln): start, snapshot, restore and
fork them, and run commands in their guests. It requires Python 3.11 or later, has no other
dependencies, and needs the `kiln` program on the host of the VMs, which runs Linux or
[macOS](../../docs/macos.md).

Each [release](https://github.com/konradasb/kiln/releases) includes a wheel:

```bash
pip install ./kiln_vmm-VERSION-py3-none-any.whl
```

The next command installs the SDK from the latest source, which can need a `kiln` that is not
released yet:

```bash
pip install 'kiln-vmm @ git+https://github.com/konradasb/kiln#subdirectory=sdk/python'
```

```python
import kiln

with kiln.launch("/run/web.sock") as vmm:
    vmm.run(
        kiln.VmSpec(
            name="web",
            boot=kiln.BootSpec(kernel="/images/vmlinux"),
            memory=kiln.MemorySpec(size="512MiB"),
            disks=[kiln.DiskSpec(path="/images/web.ext4", overlay="/images/web.overlay")],
            vsock=kiln.VsockSpec(socket="/run/web.vsock"),
            lifecycle=kiln.LifecycleSpec(forkable=True),
        )
    )

    # The guest runs kiln-agent.
    agent = kiln.Agent("/run/web.vsock")
    print(agent.run(["uname", "-r"], text=True, check=True).stdout)

    # The clone continues from the same moment.
    forks = vmm.fork(
        "web",
        [
            kiln.Child("web-1", "/run/web-1.sock", vsock="/run/web-1.vsock"),
        ],
    )
```

`launch_in_jail` is the jailed variant of `launch`: the VM process has no privileges and sees
nothing of the host except one directory.

`Client.remote` controls a VM on another host, over mutual TLS. Its method `agent` runs commands in
the guest. With `TokenCredentials`, it does the same with VMs behind a gateway that identifies its
clients by access tokens. See
[remote access](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md).
`Client.migrate` moves a running VM to such a host.

`Agent.run` works like `subprocess.run`, and all functions block until they receive a response. In
an `asyncio` program, use `await asyncio.to_thread(agent.run, ["uname", "-r"])`.

`Agent.connect` connects to a TCP server in the guest, which needs no network card. The result has the
methods of a `socket`, so `http.client` can use it.

The [examples](examples) are complete programs. The following documents are in the Kiln repository:

- [Guide](https://github.com/konradasb/kiln/blob/main/docs/sdk/README.md): the main tasks, with
  code.
- [Reference](https://github.com/konradasb/kiln/blob/main/docs/sdk/python.md): all classes and
  functions.
- [Code sandbox](https://github.com/konradasb/kiln/blob/main/examples/code-sandbox/README.md):
  an HTTP service that runs untrusted code in forks of a warm VM.
- [Kiln's documentation](https://github.com/konradasb/kiln/blob/main/docs/README.md)
- [errors.md](https://github.com/konradasb/kiln/blob/main/docs/errors.md): every error code.
- [guest-agent.md](https://github.com/konradasb/kiln/blob/main/docs/guest-agent.md): how to install
  the agent in a guest.

## Development

`python3 sdk/python/generate.py` generates the models in `src/kiln/_models.py` from
`docs/openapi.json`. Run it after any API change. `cargo xtask generate-sdk-reference` generates the
reference. `cargo xtask check` runs all the checks, and `cargo xtask test` runs `labtests` with real
guests.
