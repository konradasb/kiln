# 0007: Crates and dependencies

**Context.** Firecracker keeps nearly everything in one `vmm` crate. Cloud Hypervisor has many
crates, but its `vmm` crate still has files of 7,000 lines (`device_manager.rs`) and 9,300
(`config.rs`), because it is the only place where devices, buses and configuration meet.

**Choice.**

- Use the crates in `docs/ARCHITECTURE.md`, with one for each virtio device. Each device constructs
  itself from its own part of the spec and saves its own state, so `kiln-vmm` only assembles
  finished components.
- `kiln-hypervisor` has object-safe traits, used as `dyn`. They are called on vCPU exits to
  userspace, which cost far more than a virtual call, and queues do not go through them. Generics
  would spread through every crate for no benefit.
- From rust-vmm: `kvm-ioctls`, `kvm-bindings` and `seccompiler`, and later `vhost` and the VFIO
  crates. Firecracker and Cloud Hypervisor both run them in production, and they contain little
  policy. `vmm-sys-util` comes with them, for its `ioctl` functions and epoll.
- `io-uring` and `rustix` for system calls.
- `libc` in `kiln-memory`, for the calls that `rustix` offers only through references to the data.
  Such references must not exist for guest memory.
- `libc` in `kiln-hypervisor`, for sending signals to a single thread, which `rustix` does not
  support (decision 0011).
- `crc32fast` for the checksum of snapshot streams, which uses special CPU instructions
  ([0097](0097-snapshot-streams.md)).
- `miniz_oxide` for kernels that are compressed with gzip, only on aarch64. It contains no unsafe
  code ([0191](0191-compressed-aarch64-kernels.md)).
- `zlib-rs`, `ruzstd` and `sha2` for the layers of container images. `zlib-rs` and the ring buffer of
  `ruzstd` contain unsafe code, so untrusted layers are decompressed only in a confined process
  ([0200](0200-oci-images.md), [0224](0224-faster-decompression-of-image-layers.md)).
- `log`, so that a crate can report information that must not be exposed to the guest and cannot be
  returned to the caller.
- `zerocopy`, which converts bytes from a guest into values with no unsafe code of our own, and
  `proptest` for tests.
- Our own implementations of guest memory, virtqueues, kernel loading, ACPI tables, the event loop
  and HTTP. These parse input controlled by a guest or client, or determine performance. Each is
  small and gets fuzz targets. Virtqueues were benchmarked against `virtio-queue` 0.18 on an Intel
  Pentium J5040 server: popping a chain of three buffers and returning it takes 101 ns with ours and
  210 ns with `virtio-queue` (medians of 11 runs of a million).

**Why not `vm-memory` and `virtio-queue`?** They are generic over memory backends, bitmaps and queue
states. Kiln has only one of each, yet the generics show up in every signature that uses these
crates. Both crates are sound, and both Firecracker and Cloud Hypervisor run them in production. If
our implementations turn out to be no simpler or no faster, we will switch to these crates.
