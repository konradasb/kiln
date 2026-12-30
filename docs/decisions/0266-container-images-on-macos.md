# 0266: Container images on macOS

**Context.** `kiln run IMAGE` requires Linux, because the processes that download and convert an
image ([0200](0200-oci-images.md)) use facilities of Linux: seccomp, Landlock, a limit for their
memory, a `memfd`, a pidfd and the signal for the end of the parent. The commands, the store, the
isolation and the converted disk should be the same on a Mac.

**Candidates.** State of 30 December 2026.

| Program | Container images on macOS |
|---|---|
| smolvm | an agent in each VM downloads the image and unpacks its layers. The host can also unpack them |
| Docker Desktop, Lima, Podman | a container engine in one Linux VM for all containers |
| libkrun, vfkit, QEMU | no support for images. The caller provides a directory or a disk |

- **A conversion in a VM** isolates it better than a sandbox profile. But each conversion would wait
  for a guest, and Kiln would have two different converters.
- **Unpacking the layers to a directory** and sharing it with the guest needs no disk. But APFS
  ignores the case of names by default, so two files of an image could become one, and it stores
  neither the owners nor the device nodes of an image without root.

**Choice.** The architecture of Linux: the same processes, the same converter and the same store.
Only the lowest layer differs, in `crates/kiln-image-store/src/process/macos`.

1. **The disk has the same bytes as on Linux.** Kiln writes ext4 itself, and never creates the files
   of an image on the host. The case of names and the file system of the Mac therefore have no
   effect. A test compares the digest of a disk with a constant on both systems.
2. **Sandbox profiles confine the processes.** The process that decompresses the layers can use only
   files that are open already. The process that downloads can also open TCP connections and reach
   `mDNSResponder`, which resolves names on macOS. Neither can open files or start programs.
3. **The parent limits the memory.** macOS applies `RLIMIT_AS` and `RLIMIT_DATA` to the reserved
   address space, which is about 415 GiB in every process, and refuses a limit of 2 GiB. The parent
   therefore reads the memory in use every 100 ms, and kills a process above 2 GiB. The process can
   exceed the limit for this time. The limits for the CPU time and for the size of a file are those
   of the kernel, as on Linux.
4. **The result of a download returns through shared memory.** It can contain a token, so it must
   not reach a disk, and macOS has no `memfd`. The parent copies the result only after the end of
   the process, and checks its size.
5. **A thread waits for the end of the parent** and then ends the process, because macOS sends no
   signal for this event.
6. **The archive for macOS contains the kernel and the guest agent** of the archive for aarch64
   Linux. The Homebrew formula installs them too.

**Consequences.**

- `kiln run alpine true` takes 0.08 s from the start of the command to its end, if the image is
  stored (Apple M4, macOS 26.5.1, 1 vCPU and 512 MiB, median of 10 runs, other programs running).
- A process that a layer or a registry has taken over can attack the kernel through more system
  calls than on Linux, because macOS has no filter for them.
- An image without a variant for arm64 cannot be used, as on aarch64 Linux.
- Kiln reads the certificate authorities of macOS from `/etc/ssl/cert.pem`. It does not use those
  that an administrator has added to the keychain, which only the Security framework can read.
  `SSL_CERT_FILE` selects another file.
- The code for Linux moved to a module of its own, and keeps its limits.
