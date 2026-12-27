# 0170: Huge pages for loaded memory on aarch64

**Context.** The first benchmark series on Graviton3 showed Kiln behind both other VMMs in the boot
time. The loader allocates each piece of 2 MiB of guest memory before it reads a file into the piece
([0150](0150-waits-during-a-vm-start.md)). It did so with an atomic compare-exchange of one byte,
which preserves a value that another thread writes at the same time.

On x86-64, the page fault of this access is a write fault, and Linux allocates a huge page. On
aarch64, Linux 6.12 handles the fault of an atomic access as a read fault:

1. Linux maps the shared huge zero page.
2. The write part of the access causes a second fault, for which Linux splits the zero page and
   allocates one page of 4 KiB.
3. Every other page of the piece is allocated separately, on its first access.

The memory of the guest kernel therefore consisted of pages of 4 KiB. In a trace of one boot per VMM
on Graviton3, the guest left to KVM for a data abort 7,660 times with Kiln and 682 times with
Firecracker. These numbers include the accesses to emulated devices.

**Choice.** On aarch64, the loader does not touch the piece first. It only calls `madvise` with
`MADV_POPULATE_WRITE`, which causes a write fault without a change of the contents. x86-64 keeps the
atomic access, because its fault only holds the lock of the mapping.

A test boots a guest on both architectures, and fails if more than 4 MiB of its memory consists of
small pages.

**Rejected.**

- *An ordinary write.* It could overwrite a value that a vCPU or a device has just written.
- *`MADV_POPULATE_WRITE` on x86-64 too.* It holds the lock of the address space while Linux clears
  the huge page, so concurrent `mmap` calls wait (0150).

**Evidence.** AWS `c7g.metal` (Graviton3, 64 CPUs), Linux 6.12, 26 December 2026. Boot of the lab
guest with 1 vCPU, 191 interleaved runs, medians with 95% intervals. Another benchmark ran on other
CPUs of the host:

| | Boot time |
|---|---:|
| Kiln before | 47.25 ms (47.00 to 47.70) |
| Kiln now | 36.65 ms (36.57 to 36.77) |
| Firecracker 1.19.0 | 37.89 ms (37.83 to 37.95) |

**Consequences.** On aarch64, `mmap` calls of the main thread can wait for the loader for the time
that Linux needs to clear a huge page. The effect on the startup time was not measured separately.
