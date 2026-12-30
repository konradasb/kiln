# Concepts

This page explains the terms that the command line, the API and the SDKs use, and links to the
details.

## Processes

Each VM has a `kiln` process of its own, which runs the vCPUs, serves the devices and answers API
requests. There is no daemon, and no process that keeps track of all VMs.

```text
kiln run, kiln pause, … ──┐               ┌── vCPUs
SDK, curl ────────────────┼─ api.sock ─ kiln ── devices
kiln expose (TCP, mTLS) ──┘               └── memory
```

| Command | What the process does |
|---|---|
| `kiln run` | becomes the VM process, attached to the console. The VM is removed when it stops |
| `kiln run --detach`, `kiln create` | leave a *background VM*, which exists until `kiln rm` |
| `kiln serve` | serves the API without a VM. A client creates the VM with `POST /v1/vms` |
| `kiln jail` | does the same without privileges, for [untrusted guests](threat-model.md#what-you-have-to-do) |

A background VM has a directory with its API socket, its state and its logs. It still exists after a
[restart of the host](operations.md#restart-of-the-host), as a stopped VM. The commands find VMs
through these directories ([runtime directory](INTERFACE.md#files)), and accept the name of a VM or
a unique prefix of it.

## Spec

The spec describes a VM: its kernel, vCPUs, memory and devices. A TOML file, the flags, the API, the
output of `kiln inspect` and a snapshot all use the same field names:

| Form | Example |
|---|---|
| File for `kiln run -f` | `[memory]`, then `size = "1GiB"` |
| Flag | `--memory 1GiB`, or `--set memory.size=1GiB` |
| API | `{ "memory": { "size": "1GiB" } }` |

Only `boot.kernel` or [`boot.firmware`](firmware.md) is required. An unknown field is an error.
[VM spec](INTERFACE.md#the-spec) has a complete example and the rules.

Some fields can change while the VM runs, with `kiln update`, `kiln resize` or
[`PATCH /v1/vms/{vm}`](api.md#changes-to-a-running-vm). [Hotplug](hotplug.md) adds and removes devices.

## States

| State | Meaning |
|---|---|
| `created` | The VM exists, and its guest has not run yet |
| `running` | The guest runs |
| `paused` | The vCPUs are stopped. The memory and the devices remain |
| `stopped` | The guest has ended. The VM records the reason, keeps its disks and network cards, and can be started again |

[States](INTERFACE.md#states) has the transitions, the reasons for a stop, and what a reboot or a
panic of the guest does.

## Images and overlays

Kiln boots a Linux kernel (ELF, `bzImage` or an arm64 `Image`), and a disk image with a root file
system. A disk image is a raw file, a qcow2, VHD, VHDX or VMDK image, or a block device.

`kiln run` also accepts a [container image](oci-images.md), such as `alpine`. Kiln converts it to a disk
image once, and starts its program with a kernel of its own.

An *overlay* is a file that receives all writes to a disk, while the image stays unchanged. Any number
of VMs can therefore use one image:

| Field | The written data when the VM is removed |
|---|---|
| `overlay` | remains in the file |
| `temporary_overlay` | is deleted |

[Disks](disks.md#overlays) compares both.

## Access to the guest

| Path | Requirement in the guest | Use |
|---|---|---|
| [Console](console.md) | nothing | boot messages, and a login on the serial port |
| [vsock](vsock.md) | a driver, `CONFIG_VIRTIO_VSOCKETS` | sockets between programs in the guest and on the host, without a network |
| [Guest agent](guest-agent.md) | vsock and the program `kiln-agent` | `kiln exec`, `kiln cp` and `kiln forward` |
| [Network](networks.md) | a driver, and an address | published ports, and connections to other hosts |
| [Metadata](metadata.md) | a network card | configuration that the guest reads over HTTP |

## Snapshots, forks and migrations

A copy of a VM continues from the same instant as the original, with the same memory, processes and
disk contents:

| | [Snapshot](snapshots.md) and restore | [Fork](forks.md) | [Live migration](migration.md) |
|---|---|---|---|
| Result | files or a stream, and any number of VMs from it | clones of a running VM | the same VM in another process |
| Place | any host with a compatible processor | the same host | any host with the same disks and a compatible processor |
| Memory | loaded on first access, or before the start | shared, and copied when written | sent while the guest runs |
| Original VM | continues | continues | is removed |

All copies have the secrets and the addresses of the original. A VM and its forks belong to one
[tenant](threat-model.md#a-family-of-forks-is-one-tenant).

## Errors

Each error has a code such as `KILN-E0403`, which never changes its meaning. `kiln explain
KILN-E0403` prints the entry of the [list](errors.md). Programs should check the code in the [error
document](INTERFACE.md#errors), and scripts the [exit code](INTERFACE.md#exit-codes).

## Next steps

- [Cookbook](cookbook.md): complete examples
- [Disks](disks.md) and [networks](networks.md): the devices of most VMs
- [API guide](api.md) and [SDK guide](sdk/README.md): VMs from a program
- [Host operation](operations.md): requirements, systemd and capacity
