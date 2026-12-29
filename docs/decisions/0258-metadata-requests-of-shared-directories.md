# 0258: Metadata requests of shared directories

**Context.** The device transfers the content of open files itself
([0148](0148-direct-access-to-shared-files.md)). All other requests, such as lookups, still go
through the file server. Each of them needs a wakeup of the server and one of the device, in
addition to those of the guest and of the queue. Programs that use many small files, such as
compilers and package managers, mostly wait for such requests.

For each lookup, the device made about 9 system calls, and was woken up without any work: the
socket reported room each time that the server had received a request. If both threads share a CPU,
this wakeup interrupts the server.

**Choice.**

- **The device waits for room only while the socket is full.** Otherwise, only replies wake it up.
- **The device receives a header together with its payload** if a single request is in flight. No
  other reply can follow then.
- **The device looks for replies once per wakeup**, and not after each request that it sends.
- **The server receives a header together with its payload**, up to 4 KiB. The rest of a large
  request goes directly to its destination.

A lookup now takes 5 system calls of the device and 3 of the server, instead of about 9 and 4.

**Rejected.**

- *Polling for the reply in the device, and for the next request in the server*, for up to 50 µs. If
  the guest and both processes share two CPUs, a poll takes the CPU from the thread that it waits
  for. Lookups of 3,000 missing files took 0.47 s instead of 0.33 s (medians of 4 boots).
- *The queues in the server.* This saves two of the four wakeups, as in `virtiofsd`. The server
  would need access to the guest memory, which is private to the VM process for live forks and lazy
  restores ([0099](0099-shared-host-directories.md)).

**Evidence.** Lab host with an Intel Pentium J5040, 29 December 2026: a guest with 1 vCPU and 256
MiB runs a shell loop on a directory in a tmpfs. All threads share two CPUs, on which other programs
run at low priority. Cloud Hypervisor uses `virtiofsd` 1.15.0. Medians of 23 interleaved boots:

| Operation | Before | Kiln | Cloud Hypervisor |
|---|---:|---:|---:|
| Create 2,000 files of 2 bytes | 1.04 s | 0.96 s | 0.75 s |
| Read 2,000 files of 2 bytes | 0.86 s | 0.78 s | 0.57 s |
| Look up 2,000 files | 0.25 s | 0.22 s | 0.15 s |
| Look up 3,000 missing files | 0.32 s | 0.29 s | 0.18 s |
| `ls -l` of 2,000 files | 0.07 s | 0.06 s | 0.07 s |

**Costs.** Cloud Hypervisor remains faster for single requests on small files. This is the price of
a server without access to guest memory. An invalid reply of the server can now fill the buffers of
its request before the device detects the error. The guest receives `EIO`, and ignores the content.
