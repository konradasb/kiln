# 0099: Shared host directories

**Context.** Guests mount host directories over virtio-fs. The usual design is a device in the VMM
that connects to `virtiofsd` over vhost-user, as in Cloud Hypervisor. The daemon maps the guest's
memory and handles the queues itself, so the memory must be shared between processes. In Kiln,
shared memory excludes live forks ([0058](0058-a-forked-vm-is-a-forked-process.md)) and lazy
restores, and makes a boot 56 ms slower ([0028](0028-private-guest-memory.md)).

**Choice.** Kiln has its own FUSE server, `kiln-file-server`, in a separate process. The device,
`kiln-shared-directory`, copies requests from the queues to a Unix socket and replies back. Guest
memory stays private to the VM process.

- **The device does not interpret requests.** Each request has exactly one reply, and replies arrive
  in order. The worker thread, which has access to guest memory, never opens a file. Since
  [0148](0148-direct-access-to-shared-files.md), the server passes open files to the device, which
  transfers their content itself.
- **The server is a fork of the VM process**, one for each shared directory. It works in a jail,
  which contains no programs, and Kiln remains one file.
- **The server starts before the guest has memory.** On a restore, the memory exists first, so it is
  excluded from the fork with `MADV_DONTFORK`. Otherwise the guest's memory would become
  copy-on-write.
- **The server is confined to the directory:** `chroot` where permitted, Landlock, a system call
  filter of its own, and at most the capabilities `CAP_CHOWN`, `CAP_DAC_OVERRIDE` and `CAP_FOWNER`.
- **Files are known by name.** The server identifies each file by its parent directory and name, and
  caches `O_PATH` descriptors for up to 16,384 of them. It verifies device and inode numbers when it
  opens a file again. A snapshot stores the names, and a restored server opens the files when the
  guest uses them.
- **A live fork forks the server too.** The VM process sends a new socket, and the server forks
  itself. Neither the API nor its clients take part.
- **The directory is not copied.** All forks and all restored VMs write to the same files. A copy
  for each child would require a copy-on-write file system on the host.
- **The guest caches names and attributes for 1 s.** Changes by the host appear within that time.

A VM without shared directories has neither the device nor the process, so the feature costs nothing
when it is off and needs no compile-time switch.

**Measurement.** Before [0148](0148-direct-access-to-shared-files.md), by a script on the lab host:
2 vCPUs, 1 GiB of memory, files on tmpfs, `dd` with 1 MiB blocks and an empty guest page cache,
median of 5 runs.

| | Shared directory | virtio-blk disk |
|---|---:|---:|
| Read a 512 MiB file | 992 MB/s | 2.8 GB/s |
| Write a 512 MiB file and `fsync` | 576 MB/s | |
| Read 1,000 files of up to 5 bytes | 0.24 s | |

**Rejected.**

- *`virtiofsd` over vhost-user.* It requires shared memory, and a second program on every host.
  vhost-user for other back ends remains planned.
- *A server in a thread of the VM process.* A guest that took over any thread of the process would
  have the server's access to files, and the filter of the process would have to allow `openat`.

**Known limits.**

- One thread serves all metadata operations of a directory.
- After a restore, a file that was open but already deleted returns `ESTALE`, because it has no
  name.
- A file that the host replaces between a snapshot and the first use after the restore is only
  detected in the original directory. The snapshot has the inode numbers and creation times of the
  open files and of the shared directory. Those of a copy differ, so the server then identifies
  files by name. It does the same on file systems without creation times, and on overlayfs, where
  the creation time of a file changes when it is copied to the upper layer.
- POSIX ACLs and DAX are not supported. Extended attributes are an option
  ([0147](0147-extended-attributes-in-shared-directories.md)). File locks apply within one guest
  only.
- The guest cannot create device nodes other than whiteouts, or files with the set-user-ID or
  set-group-ID bit. The host would honour both. A `chmod` to such a mode fails with `EPERM`, even if
  the file has the bit on the host. Linux itself clears the set-group-ID bit silently if the caller
  lacks `CAP_FSETID`. An error is better here, because `tar`, `cp -p` and `install` then report that
  the file lacks the bit, and a file of the host does not lose the bit through an unrelated change.
- The server changes the mode of a file with `fchmod`, which needs an open file. It therefore
  refuses a `chmod` of sockets and FIFOs, which it does not open, and of files that its user can
  neither read nor write. `fchmodat2` of Linux 6.6 has no such limit. But Landlock does not restrict
  changes of modes, and without root privileges it is the only barrier around the server. With
  `fchmodat2`, a compromised server could change the mode of every file of its user.
