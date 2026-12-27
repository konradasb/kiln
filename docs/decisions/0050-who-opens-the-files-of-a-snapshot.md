# 0050: Opening snapshot files

**Context.** No thread of a VM process can open files once a guest is running
([0037](0037-what-threads-may-do-with-paths.md)). A snapshot is written long after that, to a
location that was unknown when the VM was created. A jailed VM also has its own file system.

**Choice.**

- **The client opens the files and sends them with its request**, as `SCM_RIGHTS` on the API's Unix
  socket. The VM process never sees a path. It writes where its client can write and nowhere else,
  so nobody can use it to overwrite a file that they have no right to, and a guest that compromised
  the process gains nothing. The filters allow a few more calls, on already open files.
- **The files must be regular and empty**, so that a mistake costs nobody a file.
- **The thread that loads guest memory also writes it.** It already exists, and may read all of the
  memory. The control thread continues to answer clients.
- **The VM stays paused until everything is on disk**, and `state` is written last. The memory is
  then complete, and no page has to be copied while the guest runs.
- **The request is pending until then.** If the client hangs up, the VM resumes immediately, without
  waiting for the disk. The thread checks before each 1 MiB chunk whether the snapshot is still
  wanted, and once more before `state`. Whoever wakes the devices has declared the snapshot unwanted
  before the memory changes, so a complete snapshot is also a correct one.
- **The disks are durable before `state` is written**, including disks that are not in the snapshot.
  The restored guest resumes as if the disks held everything it had written, and it may never have
  issued a flush. If the host loses power after that, disk and memory are still consistent. A disk
  that is not in the snapshot changes with each subsequent write, so it has to be copied while the
  VM is paused. On an Intel Pentium J5040 server, this takes about 3 ms for a disk with nothing to
  write, timed by hand. That is less than the variation between runs.
- **Restore is one of two ways to create a VM.** The process is not yet confined at that point, so
  it opens the directory itself, and everything after that is the same as for any other VM.

**Rejected.**

- *A directory passed to the process at startup.* The caller would have to know it in advance, and a
  guest that compromised the process could write to all snapshots in it.
- *A second process that opens files for the first.* It would have to decide which paths are
  allowed. The client's own permissions already determine that, and the kernel checks them.
- *Sending the memory over the connection.* This copies all of the memory once more, and holes are
  lost. A snapshot over a network needs it, and is not part of this decision. Streams to an open
  file of the client came later ([0097](0097-snapshot-streams.md)).

**Known limits.**

- Files cannot be sent over TCP (`kiln expose`). A client on another host requests a stream as the
  response instead ([0098](0098-snapshot-stream-as-http-response.md)).
- [0051](0051-what-a-restore-may-change.md) covers what a restored VM can have that the snapshotted
  one did not.
