# 0154: Page size of the host

**Context.** A Linux kernel for aarch64 has pages of 4, 16 or 64 KiB. Kiln assumes 4 KiB, as on
x86-64, but did not check it. On a host with larger pages, the first memory slot or the first
snapshot could fail with a misleading error.

These parts depend on the page size of the host:

- memory slots, and the bitmaps of the pages that a guest has changed;
- snapshots: a hole in the memory file is an unchanged page, and the format fixes the page size;
- `userfaultfd` and the protocol of the memory server;
- the pages of the VM identity, which KVM maps read-only;
- the memory that the balloon returns, in units of 4 KiB.

**Choice.** Kiln supports only hosts with pages of 4 KiB. `Kvm::open` checks the page size, so every
command that needs KVM fails with `KILN-E0109` before it creates anything. `kiln doctor` reports the
same finding.

**Reasons.**

- The default kernels of Debian, Ubuntu, Amazon Linux and Red Hat Enterprise Linux 9 have pages of
  4 KiB.
- Larger pages of the host increase the memory of each clone, because every write of the guest
  copies a whole page. Transparent huge pages give the same advantage for address translation.
- The project has no host with larger pages for tests.

**Rejected.** *Support for all page sizes.* A snapshot would then depend on the page size of its
host, or Kiln would have to track parts of pages.

**Known limits.** The page size of the guest kernel is independent of the host. Guests with larger
pages are not tested.
