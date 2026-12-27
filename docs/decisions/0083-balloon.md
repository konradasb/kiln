# 0083: Memory balloon

**Context.** A guest never returns memory on its own: the host keeps every page that the guest has
ever used. Firecracker and Cloud Hypervisor have a balloon with statistics and free page reporting,
and Firecracker has free page hinting as a developer preview.

**Choice.**

- **A returned page is only discarded, with `madvise`.** The guest expects nothing of the page's old
  contents. This therefore also holds for memory mapped from a snapshot file: the guest may find the
  file's contents there. Firecracker maps new memory over such pages, which can add a mapping or two
  each time, and Linux allows 65530 by default.
- **Adjacent pages are coalesced into one range,** in whatever order the guest names them, and each
  range costs one system call.
- **A page can be returned before all memory is populated.** A lazily restored VM keeps its pager
  until no page is missing. If the guest reuses a page that it returned in the meantime, the pager
  supplies zeros. Otherwise the guest would wait indefinitely, because that page has already been
  delivered.
- **A returned page counts as unchanged** for incremental snapshots. A snapshot may hold any
  contents for it, and has a hole there where possible.
- **Statistics are current as of the request.** Firecracker polls the guest on a timer, and Cloud
  Hypervisor responds with the guest's reply to the previous request. A client does not know how old
  the numbers are. Kiln waits for the guest, and returns no statistics after 100 ms. No guest does
  work for numbers that nobody reads.
- **A VM has no balloon unless its spec says so,** because a guest needs time to discover each
  device at boot: 3.7 ms more for this one, with a 95% interval of 2.7 to 4.5, on a cold boot of
  115.5 ms (60 boots of each kind, interleaved, on an Intel Pentium J5040 server). The balloon also
  takes 0.13 MiB of host memory. With `balloon = {}`, the balloon reports free pages, and no memory
  is set aside.
- **The size is changed with `PATCH /v1/vms/{vm}`,** using the fields of the spec. Snapshots record
  the new size, and a rebooted guest also gets it. Reading the balloon has a separate path,
  `GET /v1/vms/{vm}/balloon`, because only that operation has to query the guest.
- **Queue numbering depends on the accepted features.** Linux numbers only the queues that it uses,
  and so does Kiln. The virtio specification gives each queue a fixed number, as if all of them were
  present.

**Not a limit.** A guest that breaks the rules keeps all of its memory. It can also report whatever
it likes about itself.

**Free page hinting,** which reclaims all free memory at once, is the subject of
[0100](0100-free-page-hinting.md).
