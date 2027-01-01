# kiln-cpu-caches

Description of the CPU caches of the host, for the firmware tables of a guest.

**Used by** `kiln-acpi`, `kiln-device-tree` and `kiln-vmm` · **Any operating system** · **`unsafe`
only for `sysctl` on macOS**

## The problem

Programs and the kernel choose block sizes by the sizes of the CPU caches. On x86-64, the
instruction `CPUID` reports them. Aarch64 has no such instruction for a guest, so a VMM
has to describe the caches in its firmware tables. Without a description, Linux shows caches without
a size in `/sys/devices/system/cpu`, and its memory allocator returns pages in smaller batches.

## How it works

`of_host` requests the caches from the host kernel at its first call, and returns a list of levels.
Linux describes those of the first CPU in `/sys/devices/system/cpu/cpu0/cache`. macOS has values of
`sysctl`, such as `hw.l1dcachesize`, for its efficient processor cores.

| Type | Contents |
|---|---|
| `CacheLevel` | the caches of a level, and which vCPUs share them |
| `Cache` | the kind, the size, the line size and the number of sets, which macOS does not describe |
| `CacheSharing` | each vCPU has its own cache, or all vCPUs share one |

- **Only the last level can be shared,** if several CPUs of the host share it. A guest has no CPUs
  with several threads.
- **An incomplete description is ignored.** If the host kernel does not know a property, which is
  common in VMs, the list is empty, and the guest sees the defaults of the hypervisor.

The device tree ([`kiln-device-tree`](../kiln-device-tree/README.md)) and the ACPI table PPTT
([`kiln-acpi`](../kiln-acpi/README.md)) contain this description. `kiln-vmm` also writes the types
of the caches into the register `CLIDR_EL1` of each vCPU.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 read the same files on Linux. They do not run on macOS.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the types |
| `host.rs` | the caches of this host, which are read once |
| `host/sysfs.rs`, `host/sysctl.rs` | the description by Linux and by macOS |

## Tests

```bash
cargo test -p kiln-cpu-caches
```

The tests read the description of a simulated host, and that of a Mac if they run there.
`crates/kiln-vmm/tests/linux_guests/caches.rs` compares such a description with the caches that a
Linux guest reports, with a device tree and with ACPI.

## Design decisions

- [0153](../../docs/decisions/0153-processor-caches-of-aarch64-guests.md): CPU caches of aarch64
  guests
