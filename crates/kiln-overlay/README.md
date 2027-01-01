# kiln-overlay

Copy-on-write overlay format for disks.

**Runs in** the VM process and in the disk commands of the CLI · **No `unsafe`**

## The problem

Many VMs start from the same disk image, and each changes only a small part of it. A full copy of
the image for each VM costs time and space.

With an *overlay*, all VMs share one read-only image, the *base*. Each VM stores its own writes in a
separate file:

```text
             VM "web"               VM "api"
           ┌───────────┐          ┌───────────┐
overlay    │ web's     │          │ api's     │     one file per VM
           │ writes    │          │ writes    │
           └─────┬─────┘          └─────┬─────┘
                 └──────────┬───────────┘
                    ┌───────┴───────┐
base                │  debian.ext4  │               read-only, shared
                    └───────────────┘
```

Overlays are also the basis for disks in forks and snapshots.

The indirection costs little. With 4 KiB random I/O at a queue depth of 32, a guest reached 109,800
writes/s with an overlay, and 112,700 writes/s on the image itself. The difference is smaller than
the variation between runs. (Medians of four runs of 2 s with `fio` on an Intel Pentium J5040, with
both files in memory.)

## Background: writes, flushes and crashes

A disk consists of *sectors* of 512 bytes. A write is complete for a program long before the data is
on the physical disk: the kernel keeps it in memory at first, and writes it later in any order. A
*flush* (or *sync*) waits until all previous writes are *durable*, that is, survive a power failure.

File systems and databases in the guest depend on flushes. If a flush succeeds and the data is lost
nevertheless, the guest file system can become corrupt. An overlay format must therefore define what
a crash of the host can leave behind.

A *sparse* file has holes: regions that were never written. They read as zeros and occupy no space
on the disk.

## How it works

An overlay is one sparse file with three parts:

```text
┌────────┬──────────────────┬─────────────────────────────────────────┐
│ header │ map, and reserve │ data                                    │
│ 4 KiB  │ 1 bit per sector │ sector n at offset n × 512              │
└────────┴──────────────────┴─────────────────────────────────────────┘
```

A set bit in the map means that the overlay contains the sector. Otherwise, the sector is read from
the base. The host file system allocates the space, so the format needs no allocation tables.
[docs/overlay-format.md](../../docs/overlay-format.md) is the specification.

**One bit per sector.** Other formats use blocks of 64 KiB, for example. A write of 4 KiB then
requires a copy of the remaining block from the base. With one bit per sector, no write is smaller
than the unit of the map. The cost is memory: 4 KiB for each 16 MiB region with written sectors, or
at most 2.5 MiB for a disk of 10 GiB. In general, the limit is 1/4096 of the size of the disk. The
space that the overlay occupies on the storage is no limit: a file system that compresses can store
a long map in a few blocks.

**Size.** The disk can be larger than its base, and can grow while a guest uses it. Sectors beyond
the end of the base are zeros. A larger disk needs a longer map, so a new overlay reserves space for
the map of a disk of 1 TiB, or of 16 times the initial size if that is more. The reserve is a hole
of 256 MiB for 1 TiB, and occupies no space on the storage. The data never moves.

**Commit.** A flush of the guest consists of three steps:

```mermaid
flowchart LR
    a["1. sync the data"] --> b["2. write the changed<br>map pages"] --> c["3. sync the map"]
```

The order guarantees that every durable bit has durable data. In the reverse order, a crash could
leave a bit without data, and the sector would lose its content from the base. If the map has not
changed, step 1 is sufficient. This is the case for a guest that overwrites existing files.

**Layers.** A fork ends all writes to the overlay of a VM: it is *frozen*, and becomes a layer. The
parent and its children each continue with a new overlay on top:

```text
   parent's overlay     child's overlay
          └──────────┬─────────┘
                  layer 1            frozen by the second fork
                  layer 0            frozen by the first fork
                   base
```

A read searches the overlay first, then the layers from the highest to the lowest, and finally the
base. A layer can be smaller than the one above it, if the disk has grown between two forks. A disk
can have up to 16 layers. `kiln disk merge` combines several into one, even for a running VM.

Each file contains a random ID of its contents, and the ID of the contents below it. Kiln thereby
detects missing, swapped or foreign layers.

**Snapshots.** A snapshot stores a disk as a layer too. An incremental snapshot contains only the
sectors written since the previous one. A second map tracks them, because an overwritten sector does
not change the first map. The guest continues to run during the copy. A write to a sector that is
not copied yet has to wait, and this sector is copied next.

**Migrations.** A live migration can copy an overlay to another host while the guest writes to it.
A log records the sectors that are written during the copy, and the next pass copies them again. The
overlay on the other host is marked as incomplete until it contains everything, so no VM can use a
partial copy.

**No I/O for guest data.** This crate determines positions and the order of steps.
[`kiln-block`](../kiln-block) transfers the data with `io_uring`, and executes the steps of a
commit. The tests can therefore simulate a crash between any two steps.

## How it fails

- **The host crashes:** all flushed data exists. Later writes to new sectors can be lost, as with a
  physical disk with a write cache.
- **Kiln is killed:** the same applies, because the map in memory is newer than the one in the file.
  A VM that ends normally writes the map first.
- **The host crashes after a resize:** the disk has its new size, or its old size if the guest has
  not flushed any data beyond it.
- **A sync fails:** all later flushes fail too, until the overlay is opened again. Linux reports
  such an error only once and discards the data, so a later success would be misleading.
- **The disk of the host is full:** the guest receives an I/O error. A failed write of the map is
  repeated with the next flush.
- **The overlay does not match the disk:** Kiln compares the size of the base and the IDs, and
  refuses to start the VM. An overlay does not identify its base, so Kiln cannot detect a modified
  base of the same size.
- **The file is malicious:** it contains no file names, and the position of the data applies only to
  the file itself, so it cannot refer to other data. All fields are validated.

## Compared with Firecracker and Cloud Hypervisor

- **Firecracker 1.19.0** supports only raw images. A copy-on-write disk requires a mechanism of the
  host, such as device mapper, or an overlay file system in the guest.
- **Cloud Hypervisor 55.0** supports qcow2, the format of QEMU, including backing files. qcow2
  allocates space itself, with tables and reference counts. A flush writes the tables and syncs them
  together with the data (`sync_caches` in `qcow/metadata.rs`). A crash during this sync can leave a
  table entry without its data. An image can be larger than its backing file, but Cloud Hypervisor
  does not resize such an image.

Neither can fork a VM, or include disks in a snapshot.

## Code map

| File | Contents |
|---|---|
| `overlay.rs` | opening, lookup, and the interface for the disk device |
| `overlay/size.rs` | the size of the disk, and its growth |
| `overlay/saving.rs` | layers for snapshots, and the change tracking |
| `overlay/uncopied.rs` | sectors that a running snapshot still has to copy |
| `overlay/transfer.rs`, `overlay/received.rs` | the source and the destination of a migration |
| `overlay/located.rs` | sectors to copy, and the location of their data |
| `layers.rs` | the frozen overlays of a disk |
| `position.rs` | the position of an overlay on its disk, for a fork whose command was killed |
| `layers/message.rs` | the same in a message, for the child of a fork on macOS |
| `commit.rs` | the steps of a commit |
| `sector_map.rs` | the map in memory |
| `header.rs`, `layout.rs` | the file format |
| `error.rs` | the reasons why an overlay cannot be used |

## Tests

```bash
cargo test -p kiln-overlay
cargo xtask prove
```

- `overlay/crashes.rs` simulates crashes of the host. After random writes, flushes, I/O errors and
  resizes, an arbitrary subset of the unsynced writes survives, and the test compares all sectors
  with the last successful flush. Another test interrupts the copy of a migration.
- Further property tests compare the map with a simple set, and restored chains with the original
  disk.
- `layout/proofs.rs` proves with Kani, for every layout and every sector, that the data of a sector
  overlaps neither the map nor another sector, and ends within the file.
- The fuzz target `overlay` reads arbitrary files as overlays and layers.
- `crates/kiln-vmm/tests/linux_guests/overlays.rs` boots Linux from an overlay.

## Design decisions

- [0062](../../docs/decisions/0062-overlays-for-disks.md): the format, and the order of a commit
- [0063](../../docs/decisions/0063-disks-that-fork-with-their-vm.md): layers for forks
- [0166](../../docs/decisions/0166-merged-layers-for-a-running-vm.md): merged layers for a running
  VM
- [0230](../../docs/decisions/0230-merge-of-layers-without-a-path.md): merge of layers without a
  path
- [0064](../../docs/decisions/0064-a-fork-does-not-wait-for-the-storage.md): freezing without a wait
  for the storage
- [0066](../../docs/decisions/0066-disks-in-snapshots.md): layers in snapshots
- [0106](../../docs/decisions/0106-disk-copy-during-guest-execution.md): the disk copy during guest
  execution
- [0254](../../docs/decisions/0254-migration-of-persistent-overlays.md): the copy during a live
  migration
- [0238](../../docs/decisions/0238-direct-io-for-disks.md): files without the page cache of the host
- [0120](../../docs/decisions/0120-disks-larger-than-their-image.md): disks larger than their image
