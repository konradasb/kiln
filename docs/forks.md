# Forks

`kiln fork` clones a running VM, the *parent*. The clones, its *children*, continue from the same
instant, with the memory and the disk contents of the parent:

```console
$ kiln run --detach --name web -f vm.toml --set lifecycle.forkable=true
$ kiln fork --count 10 web
```

This creates the background VMs `web-1` to `web-10`. `--name` sets other names. On an AWS
`m7i.metal-24xl` server (Intel Xeon Platinum 8488C), one child of a 512 MiB guest runs 3.2 ms after
the start of the command, and ten children run after 20.9 ms (medians of 30 runs,
[benchmarks](BENCHMARKS.md)).

To start a clone faster, create it in advance with `--paused`. `kiln resume` then starts it. On the
same server, a paused clone runs 0.42 ms after the API request, and a new one after 2.5 ms
([results](benchmarks/aws-intel.md#live-fork-512-mib)).

Fork a VM that has done its slow work, such as starting an interpreter or filling a cache, so that
each clone starts with the result.

## Requirements

- `lifecycle.forkable = true` in the spec. The setting is off by default, because the process of a
  forkable VM is allowed to call `fork`.
- An `overlay` or a `temporary_overlay` for each disk that the guest writes to. The guest must not
  write to a disk that the clones share.
- A tap device for each child, if the network card uses one.

On a Mac, forks have the same commands and API, but [take longer](macos.md#forks).

## Shared and separate state

The parent and its children share all memory that none of them has written to since the fork. After
the fork they are independent: each can be paused, snapshotted, forked, stopped and removed.

| Resource | In a child |
|---|---|
| Memory | Shared with the parent until one of them writes to a page |
| Disks | A new overlay. Data written before the fork is a layer that all of them read |
| Network created by Kiln | A new network. The guest keeps its addresses, and the host reaches it at another address, listed in the VM's `addresses` |
| Network card on a tap device | The device given with `--net net0=tap1,tap2`. With [`vhost`](networks.md#vhost-net), the host kernel serves the card of the child too, if the client of the fork can open `/dev/vhost-net` |
| Userspace network | A new `passt` process, or gvproxy on macOS, also if the parent uses a `socket`. The published ports remain with the parent. `--net net0=ports=8081:80,8082:80` publishes others, one for each child |
| Network connections | Broken. Those of the parent persist |
| vsock | A new socket. The guest's connections are closed |
| Shared directories | The same directory. [Nothing coordinates the writes](shared-directories.md#forks-and-snapshots) |
| Console | The child's log, wherever the parent's console goes |
| Random numbers | Linux reseeds its generator, as after a [restore](snapshots.md#restore) |
| Keys, tokens and other secrets in memory | The same as in the parent |
| Host name, `/etc/machine-id`, SSH host keys and other identities | The same as in the parent. [Renew them](snapshots.md#identity-of-a-copy) if the clones provide a service |
| [Deadline](deadlines.md#copies-of-a-vm) | The same time and action. The full time counts from the fork |

- **Overlay files.** `kiln fork` puts the new overlays beside the old one, as `web.overlay.1` and so
  on. The old overlay becomes a layer of the disk in all VMs, including the parent, so leave the
  file where it is. Overlays remain when the VMs are removed. With `--temporary-overlays DIRECTORY`,
  the overlays of the children are removed with them.
- **Overlays of a parent in a jail.** The parent reports paths inside its jail, which the SDKs do
  not translate. Specify the new overlays of the parent and of each child in the fork request.
- **Files of a child.** Kiln passes at most 253 open files to the VM with one request, and
  `kiln fork` sends several requests if necessary. The files of a single child must fit into one.
  Each queue of a network card requires a file, and a second one with
  [`vhost`](networks.md#vhost-net). A VM with four automatic networks of 64
  [`queues`](networks.md#queues) therefore cannot be forked.
- **Number of forks.** Each fork adds a layer to a disk if the guest has written to it since the
  previous fork, and a disk can have 16 layers. Merge them while the VM is running:

  ```bash
  kiln disk merge --vm web --output web.merged
  ```

  The guest is paused only for the replacement of the layers, not for the merge. The original layers
  remain, because children and snapshots can refer to them. A paused guest writes nothing, so
  further forks add no layers. Layers from temporary overlays are
  [merged differently](#merge-of-temporary-overlays).
- **Control groups.** A child starts in the control group of its parent. To limit it separately,
  create it paused, move its process, and resume it. In this example, `/sys/fs/cgroup/web-1` is a
  control group that exists already:

  ```bash
  kiln fork --paused web
  kiln inspect web-1 | jq .process.id > /sys/fs/cgroup/web-1/cgroup.procs
  kiln resume web-1
  ```

  From then on, the memory that the child allocates counts for its own group. Memory that it shares
  with the parent still counts for the group of the VM that allocated it.
- **Guest addresses.** All clones have the same IP and MAC addresses. If they are to share one
  network, [give each child different addresses](guest-agent.md#host-name-and-addresses-of-a-fork).
- **Security.** A family of forks belongs to one tenant: its members share memory, a user and a
  jail. Read [the threat model](threat-model.md#a-family-of-forks-is-one-tenant) before you run
  untrusted code in forks.

## Merge of temporary overlays

After a fork, a temporary overlay becomes a layer without a path, which only the processes of the
parent and its children can read. `kiln disk merge --vm` merges such layers too, with these
differences:

- **State of the VM.** The VM must be running or paused, because its process writes the content of
  the layers to a file of the command. Forks and snapshots fail in the meantime with
  [`KILN-E0502`](errors.md#kiln-e0502). A reboot of the guest ends the merge.
- **Lifetime of the merged file.** The file is not temporary. The spec of the VM contains it from
  then on, and so do the specs of later children and snapshots. Keep the file until none of them
  exists.
- **Restart of the VM.** If the VM is stopped and started again, its disk has the content of the
  merged file, without the later writes.

[Decision 0230](decisions/0230-merge-of-layers-without-a-path.md) explains the design.

## Fork or snapshot

| | Fork | [Snapshot](snapshots.md) and restore |
|---|---|---|
| Source VM | must be running or paused, and is paused for some milliseconds | is no longer needed after the snapshot |
| Where | the same host | any host with a compatible processor |
| Memory | shared with the parent | shared between VMs of one snapshot, if restored lazily |
| Tenants | one | one for each copy of the snapshot |

## API

A VM process cannot open files, so **the client creates the children's resources** and sends the
open files with its request, as for a [snapshot](snapshots.md#api). The
[SDKs](api.md#client-libraries) do this. `POST /v1/vms/{vm}/forks` takes the index of each file as
`fd`:

```json
{
  "children": [{
    "name": "web-1",
    "listener": { "fd": 0 },
    "stdout": { "fd": 1 }, "stderr": { "fd": 2 },
    "networks": { "net0": { "device": { "fd": 3 }, "mtu": 1500, "tap": "tap1" } },
    "disks": {
      "disk0": { "overlay": "/web.overlay.1", "writable": { "fd": 4 }, "readable": { "fd": 5 } }
    }
  }],
  "disks": {
    "disk0": { "overlay": "/web.overlay.2", "writable": { "fd": 6 }, "readable": { "fd": 7 } }
  },
  "start": true
}
```

- **`listener`** is an already listening Unix socket, on which the child serves its API. A client
  can connect to it at once, and receives a response when the child is ready. If the child fails,
  the connection is closed, and the child's standard error says why.
- **The `disks` outside `children`** are the new overlays of the parent. The parent does not use
  them if its guest has written nothing since the last fork.
  For a disk with [`direct_io`](disks.md#direct-io), open both files with `O_DIRECT`.
- **`other_queues`** of a network contains the files of the other queues of the tap device, if the
  card of the parent has several [`queues`](networks.md#queues): `[{ "fd": 8 }]`.
- **`vhost`** of a network contains an open file of `/dev/vhost-net` for each queue pair, if the
  card of the parent has [`vhost`](networks.md#vhost-net): `[{ "fd": 9 }]`. Open the device anew for
  each file, and close the files after the request. Otherwise, they keep the memory of the child
  allocated after its end. Without `vhost`, Kiln serves the card of the child itself. The field
  exists since version 1.4 of the API, which `GET /v1/version` returns in `api`.
- **The response** contains the current state of the parent in `vm`. In `children` it contains the
  `process` of each child, or a `problem` if the host refused to create one. The other children are
  still created.
- **A request carries at most 253 files.** For more children, pause the VM and fork it several
  times.
- **Forking is not idempotent.** Sending the request again creates more children.

### Networks from the SDKs

`kiln fork` creates a network for each child if Kiln created that of the parent. A program does the
same with the SDKs, which run `kiln network create` and receive the open files of the networks:

```python
card = client.vm("web").spec.networks[0]
networks = kiln.create_networks(card, 2)
children = [
    kiln.Child(f"web-{index}", f"/run/web-{index}.sock", networks={card.id: network})
    for index, network in enumerate(networks)
]
client.fork("web", children)
for network in networks:
    network.close()
```

- **The names** are `create_networks` in Rust and Python, and `CreateNetworks` in Go. In TypeScript,
  a child requests a network with `networks: { net0: { create: true } }`.
- **A network exists until all of its files are closed.** The child has its own copies, so the
  program closes the networks after the fork.
- **The published ports** of a `user` network remain with the parent. Specify others for each child.
- **The privileges** are those that `kiln run` needs for the same network.

## Internals

| Crate | Content |
|---|---|
| [`kiln-fork`](../crates/kiln-fork/README.md) | the system call `fork`, and what the child inherits |

Decision records:

- [0058](decisions/0058-a-forked-vm-is-a-forked-process.md): Live fork through `fork(2)`
- [0059](decisions/0059-only-forkable-vms-may-fork.md): Opt-in forking
- [0060](decisions/0060-what-is-new-in-a-child.md): Guest identity in forked children
- [0061](decisions/0061-a-network-for-each-child.md): Per-child networking for forks
- [0063](decisions/0063-disks-that-fork-with-their-vm.md): Forkable disks
- [0064](decisions/0064-a-fork-does-not-wait-for-the-storage.md): Asynchronous layer durability on
  fork
- [0067](decisions/0067-who-makes-what-a-child-has.md): Creation of a child's resources
- [0108](decisions/0108-fork-latency.md): Fork latency
- [0167](decisions/0167-networks-for-forks-from-the-sdks.md): Networks for forks from the SDKs
- [0267](decisions/0267-snapshots-on-macos.md): Snapshots, migration and forks on macOS
- [0270](decisions/0270-ownership-of-processes-and-sockets-in-the-sdks.md): Ownership of processes and
  sockets in the SDKs
- [0271](decisions/0271-ready-line-of-the-relay.md): Ready line of the relay
- [0279](decisions/0279-records-of-interrupted-commands.md): Records of interrupted commands
