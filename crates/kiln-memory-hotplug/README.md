# kiln-memory-hotplug

virtio-mem device for memory hotplug.

**Used by** `kiln-vmm` · **Linux only** · **No `unsafe`**

## The problem

Some guests need a lot of memory, but only at times: a build machine during a build, or a database
during a report. If the guest always has this memory, the host cannot use it for other VMs.

This crate changes the size of guest memory while the VM runs:

```bash
kiln run --detach --name web --kernel vmlinux --memory 1GiB --set memory.max=8GiB
kiln resize web --memory 4GiB
```

In a test, a guest grew from 256 MiB to 1 GiB, wrote a file of 600 MiB, and deleted it. When the
host then asked for the memory, the guest had returned all of it after 46 ms (four runs with the
same result, Intel Pentium J5040).

## Background: two ways to change the size

**A balloon** ([`kiln-balloon`](../kiln-balloon)) starts with the maximum size and takes memory
away. A driver in the guest allocates memory and hands it to the host. The guest needs page
structures for the maximum size, about 1.6% of it, even while it does not have the memory. It can
also take the memory back at any time.

**Hotplug** starts with a small size and adds memory. Physical machines do so with memory modules.
For VMs, there is the *virtio-mem* device: a range of guest addresses that is divided into blocks.
The guest *plugs* a block to use it, and *unplugs* it to return it.

A block can be unplugged only if it is empty. Linux moves the contents of a block to other memory,
but cannot move all data of the kernel itself. The kernel should therefore not place such data in
hotplugged memory. Kiln sets a kernel argument for this.

## How it works

The host changes only the requested size. The guest decides which blocks to plug or unplug:

```mermaid
sequenceDiagram
    participant H as Host
    participant D as Device
    participant G as Driver in the guest
    H->>D: requested size: 4 GiB
    D->>G: configuration changed
    loop until the size is reached
        G->>D: plug blocks
        D->>D: register the blocks with KVM
        D->>G: done
    end
    D->>H: event: memory-resized
```

- **The limit is enforced.** Each block is a separate KVM memory slot. KVM does not know an
  unplugged block, so the guest cannot access it, even without a cooperative driver. A plug request
  beyond the requested size is rejected.
- **Block size.** Slots have a cost: registering 512 of them takes about 14 ms. Kiln uses at most
  512 blocks. A block has 2 MiB for a maximum size of up to 1 GiB, and more for larger sizes.
- **Boot memory is permanent.** The guest never has less memory than at boot.
- **The state of the blocks is part of guest memory** (`kiln-memory`), and not of the device. Other
  devices therefore also reject addresses in unplugged blocks. Snapshots and forks need no special
  case.

After a reboot, all blocks are unplugged. The new driver plugs them again.

The blocks stay the same during a live migration, because the destination allocates them at its
start. The device answers that it is busy, and notifies the driver at the end. The driver then
repeats its request.

## How it fails

- **The guest cannot free a block:** it keeps the block. The size in `kiln inspect` shows the actual
  size.
- **The guest has no virtio-mem driver:** the size does not change.
- **The host cannot provide or remove a block:** the whole request is rolled back, and the driver
  can try again. If the host also refuses the rollback, the driver gets an error, after which Linux
  stops using the device. The guest keeps its current memory.
- **The vCPUs and a passed-through device have different memory,** because the host refused to undo
  half of a change: the VM ends with KILN-E0104.
- **The guest shrinks too far:** the kernel can run out of memory for its own data, and fail to grow
  again or panic. [docs/memory.md](../../docs/memory.md#memory-hotplug) describes the safe range.
- **The driver sends invalid requests:** requests for unknown blocks are rejected. After a violation
  of the virtio protocol, the device ignores the driver until it resets the device.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| virtio-mem | yes | yes | yes |
| ACPI hotplug | no | no | yes, deprecated |
| Block size | from 2 MiB, by maximum size | from 2 MiB, configurable | 2 MiB |
| Unplugged memory is inaccessible | per block | per slot of 128 MiB or more | no |
| Host learns that the size is reached | event | by polling | by polling |

In Cloud Hypervisor, KVM knows the whole range from the start. A malicious guest can therefore use
unplugged memory. Firecracker removes memory from KVM if a whole slot is unplugged.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `MemoryHotplug`, the device, and the processing of a request |
| `blocks.rs` | plugging and unplugging of blocks |
| `held_blocks.rs` | the refusal of changes during a migration |
| `driver.rs` | the notification of the driver |
| `request.rs` | the format of requests and responses |
| `registers.rs` | the configuration space, with the requested size |

## Tests

```bash
cargo test -p kiln-memory-hotplug      # on Linux
```

- The unit tests simulate a driver, including a malicious one, and a hypervisor that runs out of
  slots.
- The fuzz target `memory_hotplug` sends arbitrary requests.
- `crates/kiln-vmm/tests/linux_guests/growing_memory.rs` resizes Linux guests, and combines this
  with snapshots, forks and a memory server. `resized_migration.rs` combines it with migrations.

## Design decisions

- [0084](../../docs/decisions/0084-memory-that-grows.md): virtio-mem, the block size, measurements,
  and the limit of the boot memory
- [0262](../../docs/decisions/0262-unchanged-hotplug-memory-during-a-migration.md): the refusal of
  changes during a migration
