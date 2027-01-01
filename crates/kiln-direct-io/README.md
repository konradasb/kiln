# kiln-direct-io

Direct I/O to disk images, without the page cache of the host.

**Used by** `kiln-block`, `kiln-image`, `kiln-image-formats`, `kiln-overlay`, `kiln-sdk` · **Any
operating system**, with the queries of open files only on Linux · **No `unsafe`**

## The problem

By default, Linux keeps the data of a disk image in its page cache. This makes repeated reads fast,
but it has two effects on a host with many VMs:

- **Memory.** The page cache uses all free memory of the host, and a guest usually has a second copy
  of the same data in its own page cache.
- **Latency.** A write only reaches the page cache. Linux writes the data to the storage later, and
  delays further writes once too many pages are modified, also those of other VMs.

With `O_DIRECT`, Linux transfers the data between the storage and the memory of the guest. The
kernel then refuses every request that is not aligned to the blocks of the storage. A guest is
untrusted and can send any request, so a refusal by the kernel must not become an I/O error or a
wrong result.

## Background: the alignment of direct I/O

The kernel requires three alignments:

| Value | Common requirement |
|---|---|
| Position in the file | a logical block of the storage: 512 or 4096 bytes |
| Size of each buffer | the same |
| Address of each buffer | between 4 and 512 bytes, depending on the driver |

Since version 6.1, `statx` reports them for a file (`STATX_DIOALIGN`). A Linux guest with a file
system of 4 KiB blocks sends almost only aligned requests. The others come from smaller blocks, from
firmware and boot loaders, and from malicious guests.

virtio-blk has sectors of 512 bytes. A guest can therefore write a part of a block of 4096 bytes.
The host has to read the block, change this part, and write the whole block.

## How it works

**Alignment.** `Alignment::of` queries the requirements of an open file. If the kernel does not
report them, the result is 4096 bytes, which suits all common drives. A confined process cannot call
`statx`, so `Alignment::of_passed` assumes 4096 bytes for each file that another process has opened
with `O_DIRECT`.

**Transfers.** `Alignment::accepts` decides whether the kernel can use the buffers of a request
directly. Otherwise, `BlockTransfer` describes the next step through an aligned buffer:

```text
           block 0         block 1         block 2         block 3
       ┌───────────────┬───────────────┬───────────────┬───────────────┐
write          ░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░
       └── step 1 ─────┴── step 2 ─────────────────────┴── step 3 ─────┘
         read block 0,   write both blocks               read block 3,
         change its end,                                 change its start,
         write it                                        write it
```

The buffer limits the size of a step, so a large request needs several steps, and no more memory.

**Order of writes.** Two writes to different sectors of the same block must not overlap in time.
Both would read the old block, and the second would undo the first. Each write therefore claims its
blocks in `BlockClaims`. If one of them is claimed, the write waits until the other one has ended.
Claims are necessary only if a block is larger than a sector.

**Metadata.** `read_exact_at` and `write_all_at` read and write the tables of images and overlays
through an aligned buffer. `AlignedBuffer` provides the same for larger copies.

## How it fails

| Event | Result |
|---|---|
| File system without direct I/O | `NotSupported` |
| File on a tmpfs | `InMemory`, because the page cache is the only storage of a tmpfs |
| Blocks larger than 4096 bytes | `TooCoarse` |
| File that another process has opened without `O_DIRECT` | `NotDirect` |

All of these errors occur before the guest uses the disk.

Some file systems accept `O_DIRECT`, but still use the page cache for a part of the requests. An
example is btrfs, for writes to files with checksums.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 always uses the page cache. Cloud Hypervisor 55.0 has `direct=on`, and also
passes unaligned requests through a buffer. The buffer is as large as the request, and nothing
prevents simultaneous writes to different parts of the same block.

## Code map

| File | Contents |
|---|---|
| `alignment.rs`, `alignment/open_file.rs` | the alignment, and its query from an open file |
| `alignment/absent.rs` | the error on systems without `O_DIRECT` |
| `transfer.rs` | the division of requests into transfers |
| `block_claims.rs` | the order of writes to the same block |
| `synchronization.rs` | the primitives for shared state, which the concurrency model in `kiln-block` replaces |
| `aligned_buffer.rs` | aligned memory, and reads and writes of metadata |

**Tests.** `cargo test -p kiln-direct-io`, on any operating system. Property tests execute reads and
writes with any alignment on an array, and compare the result with the same operation without
blocks. `cargo xtask prove` proves with Kani that no step exceeds the buffer or the request.
`kiln-block` tests the requests of a guest.

**Decisions.** [0238](../../docs/decisions/0238-direct-io-for-disks.md) direct I/O for disks.
