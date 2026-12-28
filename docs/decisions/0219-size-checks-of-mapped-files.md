# 0219: Size checks of mapped files

**Context.** A guest accesses the image of a pmem device, and the files of a lazily restored
snapshot, through mappings of the VM process. If another process truncates such a file, a thread of
Kiln that accesses a missing page receives `SIGBUS`, and Kiln ends the VM with an error
([0069](0069-a-snapshot-is-mapped-as-memory.md)).

A vCPU does not always cause this signal. On x86-64, KVM handles its access as an asynchronous page
fault, whose error KVM ignores. KVM then repeats the access forever inside `KVM_RUN`, and the guest
hangs without an error.

**Choice.** Kiln keeps a descriptor of each mapped file, and its size at the time of the mapping.
While the guest runs, the control thread compares the sizes every 5 s with one `fstat` for each
file. If a file has become smaller, the VM ends with KILN-E0517 for a pmem image, and with
KILN-E0505 for a snapshot.

- **Only VMs with mapped files have this timer.** The control thread of any other VM still sleeps
  until an event.
- **The check does not read the storage**, so a slow disk does not delay the API of the VM.
- **It needs no new system call** in the seccomp filters.
- **A child of a fork checks the files too**, because it inherits the descriptors.
- **Files on NFS, SMB, Ceph, 9P and FUSE are not checked.** A request for their size can block for
  as long as the server does not respond, and the control thread also serves the API.

**Rejected.**

- *A notification by fanotify or inotify.* It needs no timer, but Linux limits both to 128 instances
  for each user by default. A host can run more VMs, and other programs of the user need instances
  too, such as malware scanners.
- *Reading the last page of each file.* This needs no descriptor, but blocks the control thread
  while the storage is slow.
- *Hiding asynchronous page faults from the guest.* KVM then halts the vCPU instead, and repeats the
  access in the same way.

**Known limits.**

- A guest can hang for up to 5 s before the VM ends.
- A file that is truncated and extended again between two checks is not detected.
- A read error of the storage does not change the size. If only a vCPU reads the page, the guest can
  still hang on x86-64.
