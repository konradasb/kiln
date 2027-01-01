# Jail

`kiln jail` runs a VM process as an unprivileged user, in a root directory, a network and a control
group of its own. Use it for untrusted guests, so that a guest that escapes its VM reaches nothing
else. It needs root to set up the jail, and the VM process itself has no privileges.

```sh
install -d /srv/web
install vmlinux /srv/web/vmlinux
install --owner 61001 --group 61001 --mode 600 rootfs.ext4 /srv/web/rootfs.ext4

kiln jail --root /srv/web --user 61001 \
  --cgroup kiln/web --cgroup-limit memory.max=1088M --cgroup-limit pids.max=64 &

until test -S /srv/web/run/api.sock; do sleep 0.1; done
curl --unix-socket /srv/web/run/api.sock http://kiln/v1/vms --data-binary '{
  "spec": {
    "boot": { "kernel": "/vmlinux" },
    "memory": { "size": "1GiB" },
    "disks": [{ "path": "/rootfs.ext4" }]
  },
  "start": true
}'
```

`kiln jail` becomes `kiln serve` inside the jail, by `exec`. The process ID that the caller received
is therefore that of the VM. If a wrapper such as `sudo` starts the command, the caller can
recognise the process by its [launch ID](INTERFACE.md#versions) instead. The [API](api.md) takes paths
inside the jail.

## Restrictions

| Resource | In the jail |
|---|---|
| Files | Only `--root`, mounted without `setuid` and program execution. File systems that you mount below it keep their own options. The rest of the host's file system is unmounted |
| User | `--user UID[:GID]`, without capabilities, supplementary groups or a way to gain privileges |
| Network | The namespace in `--network-namespace`, or an empty one |
| Host name, System V IPC | Separate namespaces |
| Other processes | Not visible in `/proc`, which is read-only |
| CPU, memory, processes, I/O | The limits of `--cgroup` |
| Open files | 2048, or `--open-files`. 512 of them are not available for vsock connections and shared files of the guest, or half of a limit below 1024 |
| Size of written files | `--file-size`, or no limit. A write beyond it fails, and the VM continues |
| Core dumps | None, because they can contain data of the guest |

The seccomp filters and Landlock rules of every VM apply in addition
([threat model](threat-model.md#defences)).

The jail shares the process ID namespace of the host. A process of one user can reach others of the
same user, so **give each VM a user and a group that nothing else on the host uses.** The numbers
need no entry in `/etc/passwd`.

## Root directory

Put everything that the spec names into the directory before the VM is created: the kernel, disks,
and the sockets of a memory server, of a disk server, of `vsock.host_ports`, of passt or of a
[vhost-user back end](vhost-user.md#security). Bind mounts work too. For the socket of a server that
can be restarted, mount its directory: a mount of the socket itself still refers to the old one
after a restart.

- **The jail user must be able to read these files**, and to write to its disks.
- **`kiln jail` adds** `/dev/kvm`, `/dev/net/tun`, `/dev/vhost-net`, `/dev/userfaultfd` and the
  directory of the API socket, `/run` by default. Existing files stay as they are.
- **`kiln jail` mounts a read-only `/proc`** that shows only the VM process. Kiln reads its own page
  table there, to skip unused memory in a snapshot and to record a
  [working set](snapshots.md#working-sets). An [added disk](hotplug.md#adding-a-disk) with a disk server needs
  it for a new connection to the server. If the root directory is read-only, create the directory
  `proc` in it beforehand.
- **`kiln jail` removes nothing**, neither the directory nor the control group. Remove both when the
  VM process has exited.
- **Do not reuse the directory for another tenant**, and never place a file in the directories of
  two tenants if either can write to it.

As an alternative to files in the directory, a client can open files outside the jail and
[pass the descriptors](INTERFACE.md#file-descriptors-in-place-of-paths). This also works for the
directory of a snapshot, whose files the jail user must be able to read. Many jailed VMs can thus
share one snapshot, and the root directory of a waiting jail needs no change for a restore. With the
Python SDK:

```python
snapshot = os.open("/snapshots/web", os.O_RDONLY)
image = os.open("/images/root.ext4", os.O_RDONLY)
overlay = os.open("/overlays/web-7", os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
os.fchown(overlay, 61001, 61001)  # The jail user opens an overlay again.
disk = kiln.DiskOverrides(path=f"/dev/fd/{image}", overlay=f"/dev/fd/{overlay}")
client.restore(f"/dev/fd/{snapshot}", overrides=kiln.SpecOverrides(disks={"disk0": disk}))
```

If the jail user may not read the files of the snapshot either, [pass each
file](snapshots.md#restores-from-open-files) instead of the directory. The jail user then needs no
permission for the snapshot.

The [further files of an image](disks.md#image-formats) that is not `raw` and the socket of a disk
server must still be in the root directory.

## Networking

The network of a jail is empty by default. A VM can still have a network card, in one of three ways.

**A network that the client creates.** The client, which has the necessary privileges, creates the
network outside the jail and passes its open files. The VM then has the same network as an unjailed
one with `backend = "automatic"`, including [egress rules](networks.md#guest-egress-policy) that you
can change while the VM runs. With the Python SDK:

```python
card = kiln.NetworkSpec(id="net0", backend="automatic", reach=["internet"])
[network] = kiln.create_networks(card)
client.run(kiln.VmSpec(boot=boot, networks=[card]), networks={"net0": network})
network.close()  # The VM has its own copies of the files.
```

The other SDKs have the same option, which also works for a restored VM. The
[API](INTERFACE.md#networks-of-the-client) describes the request. The VM process enforces the egress
rules, so they do not bind a guest that has taken over the process ([limits](networks.md#caveats)).

**A tap device.** Create a namespace with a tap device that belongs to the jail user, and connect
the namespace to the host as you need:

```sh
ip netns add web
ip -n web tuntap add tap0 mode tap user 61001 vnet_hdr
ip -n web link set tap0 up

kiln jail --root /srv/web --user 61001 --network-namespace /run/netns/web
```

The spec then has `"networks": [{ "tap": "tap0" }]`.

**Userspace networking.** Run [a passt process outside the
jail](networks.md#connecting-to-a-running-passt). Its socket is in the root directory, and must
belong to the jail user:

```sh
passt --socket /srv/web/passt.sock ...
chown 61001 /srv/web/passt.sock
```

The spec then has `"networks": [{ "backend": "user", "socket": "/passt.sock" }]`. Run passt as a
user other than the jail user, so that a compromised VM process cannot control it. If root starts
passt, it changes to the user `nobody`.

## PCI devices of the host

Name each [device](pci-passthrough.md) that the VM uses, once for the jail and once in the spec:

```sh
kiln jail --root /srv/web --user 61001 --host-device 01:00.0
```

The spec then has `"host_devices": [{ "address": "01:00.0" }]`. The device must be bound to
`vfio-pci` before the jail starts.

- **The jail contains only the named devices:** their nodes in `/dev/vfio`, and what identifies them
  in `/sys`. Both directories are in memory. They hide directories of the same name in the root
  directory, and vanish with the jail. If the root directory is read-only, create `dev/vfio`, `sys`
  and the link `dev/iommu` to `/dev/vfio/iommu` in it beforehand.
- **The limit for locked memory is removed,** because the kernel locks all of the guest memory for a
  device. `memory.max` of the control group still applies, so set it.
- **Two jailed VMs cannot use devices of one IOMMU group.** The kernel gives a group to one process.

## Limits

- [Traces](tracing.md#in-a-jail) can go to a socket or a file in the root directory. `kiln jail`
  passes on only the environment variables `OTEL_…`.
- `kiln ps` does not list jailed VMs. Other commands take the [path of the API
  socket](operations.md#commands-for-jailed-vms) in place of a name. `kiln metrics --socket`
  [collects their metrics](metrics.md#a-timer-for-the-node-exporter).
- A `temporary_overlay` needs a directory in the jail that the user can write to.
- `--cgroup` needs control groups version 2. Under a service manager that already creates a group
  for the process, set the limits there instead ([operations](operations.md#systemd)).
- An error of the jail itself has a code from `KILN-E0801` to `KILN-E0805`
  ([errors](errors.md#kiln-e0801)).

## Internals

| Crate | Content |
|---|---|
| [`kiln-jailer`](../crates/kiln-jailer/README.md) | namespaces, the control group, the root directory and the user |

Decision records:

- [0032](decisions/0032-the-jailer.md): A self-jailing process
- [0163](decisions/0163-proc-in-the-jail.md): `/proc` in the jail
- [0263](decisions/0263-file-descriptors-for-guests.md): File descriptors for guests
- [0270](decisions/0270-ownership-of-processes-and-sockets-in-the-sdks.md): Ownership of processes and
  sockets in the SDKs
- [0280](decisions/0280-kills-and-overlays-of-concurrent-sdk-calls.md): Kills through wrappers and
  shared new overlays in the SDKs
