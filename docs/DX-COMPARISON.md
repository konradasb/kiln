# Command comparison

The same six tasks with Kiln, Firecracker 1.19.0 and Cloud Hypervisor 55.0, in commands that an
automated test runs.

| Task | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| [Boot a VM](#boot-a-vm) | 1 | 2 | 2 |
| [Add a disk](#add-a-disk) | 1 | 1 | 1 |
| [Take a snapshot](#take-a-snapshot) | 1 | 4 | 5 |
| [Restore it](#restore-it) | 1 | 2 | 2 |
| [Fork a running VM](#fork-a-running-vm) | 1 | 6 | 7 |
| [Migrate a VM](#migrate-a-vm) | 2 | 5 | 3 |
| **All steps** | 7 | 20 | 20 |
| Lines of configuration | 5 | 18 | 0 |

A step is one command. Waits are not counted. Firecracker cannot fork or migrate a running VM, and
Cloud Hypervisor cannot fork one. Their numbers in these rows are for the nearest equivalent.

The tasks have the same requirements for all three:

- The VM runs in the background, with one vCPU and 512 MiB of memory.
- The image of the root file system stays unchanged, so that other VMs can start from it.
- A snapshot contains the disk of the guest, because its memory is useless without the matching
  disk.
- After a snapshot or a fork, the original VM continues.

[FEATURES.md](FEATURES.md) compares the features, and [BENCHMARKS.md](BENCHMARKS.md) the speed.

## Commands

All commands run in one directory, which contains the [small guest](../README.md#quick-start) of
Kiln and an empty disk:

```bash
truncate -s 64M data.img
```

### Boot a VM

**Kiln**

```bash
cat >vm.toml <<END
name = "web"
boot.kernel = "guest/vmlinux"
disks = [{ path = "guest/rootfs.ext4", temporary_overlay = "." }]
vsock.cid = 3
lifecycle = { forkable = true, hotplug = true }
END
kiln run --detach -f vm.toml
```

**Firecracker**

```bash
cat >fc.json <<END
{
  "boot-source": {
    "kernel_image_path": "guest/vmlinux",
    "boot_args": "console=ttyS0 root=/dev/vda rw init=/sbin/init"
  },
  "drives": [
    {
      "drive_id": "root",
      "path_on_host": "fc.ext4",
      "is_root_device": true
    }
  ],
  "machine-config": {
    "vcpu_count": 1,
    "mem_size_mib": 512,
    "pcie_hotplug_ports": 1
  }
}
END
cp --sparse=always guest/rootfs.ext4 fc.ext4
firecracker --api-sock fc.sock --enable-pci --config-file fc.json >fc.log &
```

**Cloud Hypervisor**

```bash
cp --sparse=always guest/rootfs.ext4 ch.ext4
cloud-hypervisor --api-socket ch.sock --kernel guest/vmlinux \
  --cmdline "console=ttyS0 root=/dev/vda rw init=/sbin/init" \
  --disk path=ch.ext4,image_type=raw --serial file=ch.log --console off &
```

Kiln writes the changes of the guest to an overlay. The other two need a copy of the image for each
VM. Cloud Hypervisor can also use a QCOW2 file on top of the image, which another command creates.

Only Kiln can run a command in the guest without a network or an SSH server in the image. This
command waits until the guest has booted:

```bash
kiln exec --wait 60 web -- uname -r
sleep 2 # The other guests have booted too.
```

### Add a disk

**Kiln**

```bash
kiln device add web --disk path=data.img,read_only=true
```

**Firecracker**

```bash
curl --fail --unix-socket fc.sock -X PUT http://localhost/drives/data -d '{
  "drive_id": "data",
  "path_on_host": "data.img",
  "is_root_device": false,
  "is_read_only": true
}'
```

**Cloud Hypervisor**

```bash
ch-remote --api-socket ch.sock add-disk path=data.img,image_type=raw,readonly=on
```

Kiln and Firecracker prepare a VM for this at its start, with `hotplug` and with
`pcie_hotplug_ports`. Hotplug is a developer preview in Firecracker.

### Take a snapshot

**Kiln**

```bash
kiln snapshot create web saved
```

**Firecracker**

```bash
curl --fail --unix-socket fc.sock -X PATCH http://localhost/vm -d '{"state": "Paused"}'
curl --fail --unix-socket fc.sock -X PUT http://localhost/snapshot/create \
  -d '{"snapshot_path": "fc.state", "mem_file_path": "fc.memory"}'
cp --sparse=always fc.ext4 fc-saved.ext4
curl --fail --unix-socket fc.sock -X PATCH http://localhost/vm -d '{"state": "Resumed"}'
```

**Cloud Hypervisor**

```bash
mkdir ch-saved
ch-remote --api-socket ch.sock pause
ch-remote --api-socket ch.sock snapshot "file://$PWD/ch-saved"
cp --sparse=always ch.ext4 ch-saved/root.ext4
ch-remote --api-socket ch.sock resume
```

The guest is paused during the copies with Firecracker and Cloud Hypervisor. Kiln copies the memory
while the guest runs, and pauses it for [a few milliseconds](BENCHMARKS.md). Its snapshots contain
the [overlay](snapshots.md#contents).

### Restore it

First, end the original VMs:

```bash
kiln rm --force web
kill %1
ch-remote --api-socket ch.sock shutdown-vmm
sleep 1
```

**Kiln**

```bash
kiln snapshot restore saved
```

**Firecracker**

```bash
firecracker --api-sock fc2.sock --enable-pci >fc2.log &
sleep 1
curl --fail --unix-socket fc2.sock -X PUT http://localhost/snapshot/load -d '{
  "snapshot_path": "fc.state",
  "mem_backend": { "backend_type": "File", "backend_path": "fc.memory" },
  "drive_overrides": [{ "drive_id": "root", "path_on_host": "fc-saved.ext4" }],
  "resume_vm": true
}'
```

**Cloud Hypervisor**

```bash
cp --sparse=always ch-saved/root.ext4 ch.ext4
cloud-hypervisor --api-socket ch2.sock \
  --restore "source_url=file://$PWD/ch-saved,resume=true" &
```

### Fork a running VM

**Kiln**

```bash
kiln fork web
```

Firecracker and Cloud Hypervisor cannot fork a running VM. The nearest equivalent is a snapshot from
which a second VM starts.

**Firecracker**

```bash
curl --fail --unix-socket fc2.sock -X PATCH http://localhost/vm -d '{"state": "Paused"}'
curl --fail --unix-socket fc2.sock -X PUT http://localhost/snapshot/create \
  -d '{"snapshot_path": "fork.state", "mem_file_path": "fork.memory"}'
cp --sparse=always fc-saved.ext4 fork.ext4
curl --fail --unix-socket fc2.sock -X PATCH http://localhost/vm -d '{"state": "Resumed"}'
firecracker --api-sock fork.sock --enable-pci >fork.log &
sleep 1
curl --fail --unix-socket fork.sock -X PUT http://localhost/snapshot/load -d '{
  "snapshot_path": "fork.state",
  "mem_backend": { "backend_type": "File", "backend_path": "fork.memory" },
  "drive_overrides": [{ "drive_id": "root", "path_on_host": "fork.ext4" }],
  "resume_vm": true
}'
```

**Cloud Hypervisor**

```bash
mkdir ch-fork
ch-remote --api-socket ch2.sock pause
ch-remote --api-socket ch2.sock snapshot "file://$PWD/ch-fork"
cp --sparse=always ch.ext4 ch-fork.ext4
ch-remote --api-socket ch2.sock resume
sed -i 's/ch.ext4/ch-fork.ext4/; s/ch.log/ch-fork.log/' ch-fork/config.json
cloud-hypervisor --api-socket ch-fork.sock \
  --restore "source_url=file://$PWD/ch-fork,resume=true" &
```

With Kiln, the clone also gets its own vsock socket, console log and disk overlay. `--count 100`
creates a hundred clones with the same command.

### Migrate a VM

These commands move the VM to another process on the same host.
[Between hosts](migration.md#migrating-a-vm), Kiln and Cloud Hypervisor need certificates too.

**Kiln**

```bash
kiln serve --detach --name moved
kiln migrate web moved
```

Firecracker cannot migrate a running VM. The nearest equivalent is a snapshot after which the source
is not resumed. The guest is paused for the whole transfer.

**Firecracker**

```bash
curl --fail --unix-socket fc2.sock -X PATCH http://localhost/vm -d '{"state": "Paused"}'
curl --fail --unix-socket fc2.sock -X PUT http://localhost/snapshot/create \
  -d '{"snapshot_path": "moved.state", "mem_file_path": "moved.memory"}'
kill "$(pgrep -f fc2.sock)"
firecracker --api-sock moved.sock --enable-pci >moved.log &
sleep 1
curl --fail --unix-socket moved.sock -X PUT http://localhost/snapshot/load -d '{
  "snapshot_path": "moved.state",
  "mem_backend": { "backend_type": "File", "backend_path": "moved.memory" },
  "resume_vm": true
}'
```

**Cloud Hypervisor**

```bash
cloud-hypervisor --api-socket ch-moved.sock &
sleep 1
ch-remote --api-socket ch-moved.sock receive-migration receiver_url=unix:migration.sock &
sleep 1
ch-remote --api-socket ch2.sock send-migration destination_url=unix:migration.sock
```

`kiln migrate` returns when the guest runs at the destination, and its exit code shows the result.
`send-migration` returns immediately, and the result is only in the event stream of Cloud
Hypervisor. All moved VMs are running:

```bash
sleep 3
kiln exec moved -- uname -r
curl --fail --unix-socket moved.sock http://localhost/ | grep -o '"state":"Running"'
ch-remote --api-socket ch-moved.sock info | grep -o '"state":"Running"'
```

```text
6.18.53
"state":"Running"
"state":"Running"
```

## The first VM

The official instructions lead from an empty directory to the first command in a guest:

| | Commands | Includes |
|---|---:|---|
| [Kiln](../README.md#quick-start) | 5 | download of Kiln and a guest, a check of the host, a VM and `kiln exec` |
| [Firecracker 1.19.0](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/getting-started.md) | 45 | download and conversion of a guest, a network with firewall rules, six API requests, and SSH |
| [Cloud Hypervisor 55.0](https://github.com/cloud-hypervisor/cloud-hypervisor/blob/v55.0/README.md) | 9 | download of the program, a guest and a firmware, a conversion of the image, a disk for `cloud-init` and SSH |

- Assignments of variables without a command are not counted, and neither are the checks in the
  guide of Firecracker.
- The guests of the other two are Ubuntu systems with a network. The guest of Kiln is a small Alpine
  Linux, and needs no network, because `kiln exec` uses vsock.
- `kiln run --net ports=8080:80` adds a network without a further command and without root
  ([networks](networks.md)).
