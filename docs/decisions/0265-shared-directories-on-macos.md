# 0265: Shared directories on macOS

**Context.** VMs on a Mac have no shared directories, because the file server uses facilities that
exist only on Linux ([0261](0261-hypervisor-independent-core.md)): `O_PATH`, `/proc/self/fd`,
Landlock, `chroot` without privileges and seccomp. The spec, the commands, the API and the isolation
should be the same as on Linux ([0099](0099-shared-host-directories.md)). A guest is hostile, so no
path, symbolic link, rename or special file may lead out of the directory.

**Candidates.** State of 30 December 2026.

| Program | Shared directories on macOS |
|---|---|
| libkrun | virtio-fs in the VM process, which addresses files by inode number (`/.vol/DEVICE/INODE`). Its security model does not regard the directory as a boundary for the process |
| smolvm | that of libkrun |
| QEMU | 9P in the VM process. `virtiofsd` requires Linux |
| vfkit | virtio-fs of Virtualization.framework |
| Lima | virtio-fs of Virtualization.framework, 9P of QEMU, or SFTP over SSH |
| Docker Desktop | virtio-fs, gRPC FUSE, or a copy that is kept synchronous |

- **Virtualization.framework** offers its file server only to its own VMs, and not to those of
  Hypervisor.framework.
- **A server in the VM process** would need access to files in the process that a guest attacks
  first.
- **Paths with `/.vol`** need no open files. But they lead to every file of the volume, so only the
  sandbox would keep a server in its directory.

**Choice.** The architecture of Linux: one process for each directory, forked from the VM process,
and the same server. Only the lowest layer differs, in `crates/kiln-file-server/src/macos`.

1. **Two barriers.** The server passes only single names to the kernel, together with the open
   directory that contains them. A name with `/`, `.` and `..` is refused, and a symbolic link is
   never followed. `O_RESOLVE_BENEATH` and `O_NOFOLLOW_ANY` protect paths with several components,
   and are therefore not necessary. The second barrier is a sandbox profile that permits access only
   below the path of the directory. It also stops a server that a guest has taken over. The profile
   contains a path, so the server loses its access if the host moves the directory.
2. **Files are known by name and inode.** macOS has no descriptor without access to the content, and
   an open takes 7.4 µs, against 0.9 µs for the attributes of a name (Apple M4, without a sandbox).
   The server therefore keeps the open directory, the name and the inode of a file, and compares the
   inode before each use. A file that the host has replaced returns `ESTALE`. Before the guest
   removes or renames a name, the server opens the file, so an unlinked file remains usable.
3. **Two names can be one file.** APFS ignores the case of names and the normalisation of Unicode by
   default. The server treats names with the same inode as names of the same file, as it does with
   hard links. The comparison happens in the kernel, on one name in one directory, so an equal name
   cannot lead elsewhere.
4. **`fsync` reaches the drive.** `fsync` of macOS leaves the data in the volatile cache of the
   drive. The server uses `F_FULLFSYNC`, which took about 4 ms instead of 0.05 ms for 4 KiB. A
   database in the guest has the same guarantee as on Linux.
5. **A receipt for each passed socket.** The kernel of macOS can disconnect a socket that is in a
   message and in no process, whenever another process closes a Unix socket. In a test with such
   processes, 7,007 of 7,027 sockets were lost, and none of 6,502 if the sender kept its descriptor
   until the receiver had the socket. The sender therefore waits for a reply before it closes its
   descriptor.
6. **The starter is not confined.** A process of macOS can install only one sandbox profile, and its
   children inherit the profile. The process that starts the servers of added directories
   ([0237](0237-hotplug-of-shared-directories.md)) therefore has none. It has no contact with the
   guest, and accepts only an open directory and a socket from the VM process. Without
   `lifecycle.hotplug`, it does not exist.

**Differences from Linux.** An operation without an equivalent fails with an error:

- Sockets, device nodes and the whiteouts of an overlay file system cannot be created without root
  (`EPERM`). The upper directory of an overlay file system therefore requires a disk.
- `fallocate` reserves space only at the end of a file, and frees whole blocks. Other modes return
  `EOPNOTSUPP`.
- Names of extended attributes have at most 127 bytes. Those of macOS (`com.apple.*`), such as the
  resource fork and the quarantine mark, stay hidden. `.DS_Store` is an ordinary file.
- A new file has the group of its directory.
- A server opens at most 16,384 files, because the limit of the whole host is 122,880 on a Mac with
  16 GiB.

[Direct access to open files](0148-direct-access-to-shared-files.md) works without a change.

**Consequences.** Measured on an Apple M4 with macOS 26.5.1, a guest with 1 vCPU and 2 GiB, a
directory on the internal drive and an empty guest page cache (BusyBox, median of 5 runs in one VM,
other programs running):

| | Result |
|---|---:|
| Read a 1 GiB file from the page cache of the host, 1 MiB blocks | 7,330 MiB/s |
| Write a 1 GiB file and `fsync`, 1 MiB blocks | 1,780 MiB/s |
| Create 2,000 files of about 30 bytes in 10 directories | 6,900 files/s |
| Read these files with `tar` | 11,000 files/s |

- Changes by the host are visible to the guest within 1 s, but cause no inotify event, as on Linux.
  A guest that removes a file under one of two equal names can see the other name for up to 1 s.
- macOS can ask the user for permission when Kiln opens a directory such as `Desktop` or
  `Documents`.
- A guest that has taken over a file server can attack the kernel through more system calls than on
  Linux, because macOS has no filter for them.
- The code for Linux moved to a module of its own, and executes the same system calls as before.
