# kiln-image

Locked image files and block devices for the disks and pmem devices of a VM.

**Used by** `kiln-block`, `kiln-vmm`, `kiln-pmem`, `kiln-served-image` · **Linux and macOS** · **No
`unsafe`**

## The problem

A file system assumes that it is the only one that writes to its storage. If two VMs mount the same
image and one of them writes, the file system is corrupt within minutes, without an error message.
The same happens if the host has mounted the block device that a VM uses. A shared image without a
writer is safe, and useful: any number of VMs can boot from one read-only root file system.

## How it works

`Image::open` checks the file type, opens the file and locks it:

| | Guest reads | Guest writes |
|---|---|---|
| Regular file | shared lock | exclusive lock |
| Block device | shared lock | exclusive lock, and an exclusive claim (`O_EXCL`) |

- **The lock is an advisory `flock`.** It protects against other processes that use `flock`, such as
  other VMs of Kiln. It does not protect against `dd`, or against Cloud Hypervisor, which uses open
  file description locks (`F_OFD_SETLK`).
- **A claim covers what a lock misses.** A lock belongs to an inode, and one block device can have
  several device nodes. The claim belongs to the device, and conflicts with a mount on the host.
- **The type is checked before the file is opened**, because opening a FIFO can block forever.
- **`Image::open` waits up to 500 ms for a lock.** Linux closes the files of a killed process with a
  delay, and `udev` locks a block device while it probes the content.
- **`Image::from_file` accepts a file that another process has opened**, for example outside a jail.
  It checks the access mode. `WhenInUse::Refuse` tries the lock only once, for threads that serve
  other clients too.
- **`Image::open_with` opens an image with `O_DIRECT`** on request, and queries the alignment that
  the kernel requires. A passed file that is open with `O_DIRECT` stays so.
  [`kiln-direct-io`](../kiln-direct-io/README.md) explains direct I/O.

## How it fails

| Event | Error |
|---|---|
| Another VM writes to the image, or uses the image that this VM wants to write to | `InUse` |
| The host has mounted the block device | `InUse` |
| The path is a directory, a FIFO or a character device | `WrongFileType` |
| The image is empty, like a network block device without a server | `Empty` |
| A passed file has the wrong access mode, or `O_APPEND` | `WrongAccess` |
| The file is on a tmpfs or another file system without direct I/O, although the disk requires it | `DirectIo` |
| A writable image with direct I/O ends within a block | `PartialBlock` |

`Image::size` reads the current size each time, because a file can grow or shrink while it is open.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 does not lock images. Cloud Hypervisor 55.0 locks the image files of its disks,
but not those of its pmem devices.

## Code map

| File | Contents |
|---|---|
| `image.rs` | `Image`, its access and its size |
| `claims.rs` | locks, claims and the wait for them |
| `synced_file.rs` | the descriptor for the syncs of the VMM, and their errors |
| `synchronization.rs` | the primitives for shared state, which the concurrency models replace |
| `error.rs` | the errors |

**Tests.** `cargo test -p kiln-image`. The tests of block devices are in
`crates/kiln-vmm/tests`, because they require privileges. `tests/synced_file_model.rs` checks with
[loom](https://github.com/tokio-rs/loom) that a write error reaches both the guest and the VMM,
whichever of them executes the sync that reports it, and that a flush does not wait forever for the
end of a sync by the VMM:

```bash
RUSTFLAGS="--cfg loom" cargo test -p kiln-image --test synced_file_model
```
