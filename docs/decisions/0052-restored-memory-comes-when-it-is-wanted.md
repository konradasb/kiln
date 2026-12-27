# 0052: Lazy restore of guest memory

**Changed by [0069](0069-a-snapshot-is-mapped-as-memory.md):** file snapshots are now mapped. The
text below still applies to memory from a server, and to files that cannot be mapped.

**Context.** A restore read all of guest memory before the guest ran. The more memory the guest had
used, the longer that took, yet a guest that answers one request needs little of it.

**Choice.**

- **Restore is lazy unless the user asks for `eager`.** All memory for which the snapshot holds data
  is withheld with userfaultfd, and each chunk is read on first access. Holes are ordinary fresh
  memory, which costs nothing.
- **A chunk is 2 MiB**, the size of a host huge page, and is moved into place as a whole, like the
  chunks of a kernel ([0031](0031-start-before-all-is-loaded.md)).
- **Each VM has a dedicated thread for this, the pager**, with the smallest filter of all: it reads
  one open file and moves pages. The pager cannot be the thread that loads the guest's boot data.
  That thread also writes snapshots, including snapshots of a guest whose memory is only partly
  loaded, so it waits on the pager itself.
- **Nothing is read ahead.** The best predictor of what a guest will need is what it needed last
  time. Kiln does not record that yet.
- **The pager outlives the devices.** A guest may have asked a device to write out memory that has
  not been read in yet. That memory must not reach a disk as zeros.
- **If the snapshot becomes unreadable, the VM ends** with KILN-E0505. The guest never continues
  with zeros: the pager knows whether vCPUs may run, and keeps the memory withheld for as long as
  they may. No vCPU runs after that. The VM cannot be resumed, and no snapshot of it can be started
  or completed.
- **No zeros leave such a VM.** Its devices must eventually be unblocked, and they then read zeros.
  `GuestMemory` therefore records a loss before any waiter is unblocked. A disk, network or vsock
  device waits until all of its outgoing data is present, and only then checks whether anything was
  lost. If nothing was, all the data it read is valid. Otherwise it fails the request, and nothing
  is sent. While no memory is withheld, the check costs one atomic load per request.
- **If the host does not let Kiln withhold memory, all of it is read first**, and the log says so.
  Lazy restore needs Linux 6.8 and permission to handle kernel faults.

**Rejected.**

- *Mapping the file privately.* This needs the least code, and it is what Firecracker does with a
  file snapshot. However, guest memory then consists of small page cache pages, each with its own
  fault, and a truncated file kills the process with a signal. Mapping would also not work for
  memory supplied by another process, which the pager can obtain in the same way.
- *Poisoning lost memory* (`UFFDIO_POISON`), so that the kernel fails to read it. Kiln's own first
  access, for example to a queue, would kill the process with a signal and no error.
- *4 KiB chunks.* Each one means a wait on the pager, and guest memory would never consist of huge
  pages.

**Found during implementation.** A vCPU whose guest is not running can wait for memory inside KVM,
where no signal reaches it: KVM writes the vCPU's steal time before each entry. If that chunk could
not be read, a pause lasted until the pager timed out after 10 s. A pause that takes over 100 ms
therefore tells the pager that all vCPUs have been interrupted. If the snapshot is unreadable, the
pager then releases the memory. Code that quiesces the devices of a paused VM also had to wait that
long, until the pager was told of every pause. Such a VM now ends in 0.1 s.

**Measured** on the lab host with a 512 MiB guest, 49 MiB of which are in the snapshot. Each mode
ran 8 times, alternating, and the times cover the whole `kiln snapshot restore` command:

| | Median | Range | Memory in use right after restore |
|---|---:|---:|---:|
| Lazy | 13.2 ms | 12.7 to 18.6 | 16 MiB |
| Eager | 35.5 ms | 35.0 to 36.4 | 77 MiB |

The file was in the page cache in every run.

**Known limits.**

- Snapshot files must not change while a lazily restored VM is running. Deleting them is safe: the
  pager holds the file open, and its space is freed when the VM ends.
- Some devices have the host kernel or another process take their data directly from guest memory,
  such as vhost-net and vhost-user. They cannot check for a loss. With vhost-net, Kiln serves
  the queues itself until the memory is complete ([0132](0132-vhost-net-as-an-option.md)).
- If nobody reads a VM's events for 10 s after its memory is lost, the pager releases the memory, as
  the process might otherwise never exit. Kiln's own programs always read the events.
