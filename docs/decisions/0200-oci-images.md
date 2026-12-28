# 0200: OCI images as root disks

**Context.** Most software for servers is published as an OCI image. Until now, users of Kiln had to
convert such an image with Docker, `mke2fs` and root privileges
([cookbook](../cookbook.md#build-a-guest-image)). `kiln run IMAGE` should start a VM from an image
in one command, without Docker and without root. This replaces the earlier decision against
container images ([0077](0077-what-a-release-consists-of.md)).

**Choice.**

- **An image becomes one read-only ext4 file, and each VM writes to an overlay.** The guest then has
  an ordinary root disk. Overlays, snapshots, forks and migration work without changes, and the VMM
  contains no code for images. Every kernel that Kiln boots has a driver for ext4.
- **Kiln writes the file system itself.** A crate merges the layers and writes ext4, without
  `mke2fs`, a mount or privileges. The owners, modes, times, links and extended attributes of the
  image are preserved. The result depends only on the image and the version of the format, so it is
  reproducible.
- **The host never mounts the file.** Only the kernel of the guest reads it.
- **The disk is larger than its content.** The file is sparse, so free space occupies no storage on
  the host.
- **A store contains one file per image**, named after the digest of the manifest and the version of
  the format. All VMs share it, and so its pages in the page cache of the host. Concurrent commands
  for one image wait for one conversion. A file gets its final name only when it is complete. Kiln
  removes nothing from the store by itself, because a stopped VM or a snapshot can need the file.
- **The image stays unmodified. `kiln-agent` is the init process, and comes from an initramfs.**
  Kiln creates this initramfs for each VM. It contains the agent and the configuration: the command,
  the environment, the user, the working directory, the host name and the network. The agent mounts
  the root disk, moves to it and starts the command. A cached image therefore works with later
  versions of Kiln, and secrets in the environment are not in the store.
- **`kiln run` downloads and converts in a child process**, which ends before the VM starts. The
  registry client, TLS, the decompression and the credentials never exist in the process of the VM.
- **The conversion is confined.** Layers are untrusted: they can contain links and names that lead
  out of the root directory, huge sizes, and compressed data that expands without limit. The process
  that reads them cannot open files or sockets. It receives the layers and the output as open files,
  and has limits for memory, the size of the disk and the number of files. Each digest is verified
  before the image is used.
- **The API and the SDKs do not know images.** They receive the converted disk, the kernel and the
  initramfs as an ordinary spec, which a command prints. The process of a VM has no access to a
  registry, not even in a jail.
- **The release contains a kernel for these guests**, because images have none. `--kernel` selects
  another one.

**Details of the conversion.**

- **One pass.** The content of a file goes to the disk while its layer is being decompressed. The
  inodes, directories and bitmaps follow after the last layer, because only then is their number
  known. Memory depends on the number of files, and not on their size.
- **An image in the older format of `docker save` is identified by the digest of its
  configuration.** This format has no manifest with digests. The configuration contains the digests
  of all layers without compression, and so identifies the same content.
- **The free space is 8 GiB by default.** An overlay needs memory in proportion to the size of the
  disk, so a much larger default would cost each VM memory.
- **The disk has a journal.** A guest that is stopped without a clean unmount can use its overlay
  again.

**Details of the download.**

- **The client is our own, without a new third-party dependency.** `kiln-registry` sends blocking HTTP/1.1
  requests with `rustls` and `httparse`, which the network API already uses. The alternative `ureq` has a
  blocking interface too. It would add several crates, and Kiln would still need its own rules for
  redirections, credentials and continued downloads.
- **Two processes download an image, and a third one converts it.** The first process finds the manifest.
  The command then knows the digest, locks the image and creates the files for the layers. The second
  process fills these files. With one process, either concurrent commands would download the same layers,
  or the process with the network would need write access to the store. The third process has neither the
  network nor the credentials, because only this one decompresses untrusted data.
- **A download process may connect to any TCP port, and read two files.** Registries redirect to other
  servers, whose ports are not known in advance. The C library reads `/etc/hosts` and `/etc/resolv.conf`
  to resolve names. Landlock allows these files and no other path. The process has no guest.
- **The command reads the credentials** before it starts these processes, because a credential helper is a
  program.
- **Documents and results return through a `memfd`** as JSON, with a limit of 52 MiB. The result contains
  a token, which must not reach a disk.
- **A later command continues an interrupted download**
  ([0241](0241-continued-image-downloads.md)).
- **All servers need TLS 1.3**, so the program contains no older protocol. In December 2026,
  handshakes succeeded with the registries of Docker, GitHub, Quay, AWS, Google, Microsoft, Red Hat,
  GitLab and Kubernetes, and with several of their storage services. One storage service of Docker Hub
  did not respond to the check. Pulls from Docker Hub used another one.
- **The host provides the certificate authorities.** A list in the program would become outdated, and
  would exclude the authority of a company.
- **Plain HTTP is automatic for loopback addresses only**, as in Docker. `--plain-http` belongs to
  `kiln image pull`, and not to `kiln run`, so that a VM does not start from an unprotected source by
  habit.
- **`--pull` has the values of `docker run`.** The default, `missing`, does not ask the registry for a
  newer image. A start therefore depends on the network only once.

**Details of the store.**

- **The directory is `~/.local/share/kiln/images`, and not in `~/.cache`.** Users and tools empty a
  cache at any time, and VMs and snapshots need the disks. The store of root is
  `/var/lib/kiln/images`. `KILN_IMAGES` selects another directory.
- **`kiln image remove` checks the VMs that it can know:** the specs of all VMs of the user, and the
  locks of the disks, which running VMs of all users hold. Snapshots can be anywhere, so Kiln cannot
  find those that need an image. A new import creates the same disk again, which repairs them.
- **The conversion is a fork of the command.** A separate program would need an installation and a
  search path. The fork requires that the command has no other threads, which is checked.
- **The parent reads the documents of the image and the headers of an archive.** They are small, and
  their parsers have no unsafe code. The confined process handles everything that is compressed.
- **An archive can come from a pipe or be compressed as a whole.** `docker save NAME | kiln image
  import -` needs no file from the user. Kiln decompresses such an archive to a temporary file,
  because the layers are not in order.
- **The digest identifies the image, and names are separate**, as in Docker. A name moves when a new
  image has it.

**Details of the guest.**

- **The agent is two processes.** Process 1 waits for any child, and the supervisor for the program and
  the commands of the host. In one process, the first wait could take an exit status that the other one
  needs.
- **A VM in the foreground has a process of its own**, and `kiln run` is a client of the agent. The
  serial console has one stream for output and errors, no size, and carries the messages of the kernel.
  The vsock connection has none of these problems, and `kiln exec` uses the same code. The VM
  ends with the command: the kernel sends its process a signal if `kiln run` is killed.
- **The program waits for its client in the foreground**, and otherwise starts at once. No output can be
  lost, and a short program cannot end before the connection exists.
- **The exit code is a connection attempt.** The guest connects to a vsock port of the host whose number
  contains the code. This needs no device, no listener and no agreement about time. An older host refuses
  the port like any other.
- **Kernel messages are off with `loglevel=1`**, so that the console of a background VM contains only the
  output of the program, and the message of a panic.
- **`/run` and `/tmp` are directories of the root disk**, not a tmpfs. Images store files there, and
  Docker does the same.
- **The files of a VM are next to the images.** The runtime directory is in memory, and an overlay with a
  database is not a runtime file. `kiln rm` removes them, unless a child of a fork needs them.
- **Nothing from the image is on the kernel command line.** Its length is limited, every program in the
  guest can read it, and a parameter in the text could change the boot.

**Details of the release.**

- **The kernel is that of the example guest and of the tests**, so releases contain one tested kernel. It
  is part of the archive and the package of `kiln`, next to the guest agent. A separate package would
  leave `kiln run IMAGE` incomplete, because users download packages as files, without a repository that
  resolves dependencies.
- **The archive grows by 9.4 MiB for x86-64 and by 6.9 MiB for aarch64**, which is the kernel after
  `gzip -9`.
- **The archive contains no sparse files.** The `tar` of BusyBox, the default on Alpine Linux, cannot
  unpack them. The kernel therefore starts a VM a few milliseconds later than a sparse one
  ([0151](0151-holes-of-kernel-images.md)).
- **The licence of the kernel** (GPL-2.0) and its configuration are in the archive and in the
  packages. Its complete source is a file of the same release, `kiln-kernel-source.tar` with 148 MiB:
  the licence requires the source from whoever distributes the program, and a link to the server of
  another project is not sufficient.
- **`kiln doctor` reports a missing kernel or agent**, which otherwise appears only at the first image.

**Program size.** The conversion, the store and `kiln image` add 404 KiB to the release program for
x86-64, from 8,635 to 9,040 KiB. Both crates are built at level `z`; at level 3 they would add
647 KiB. The decompression and the digests stay at level 3, which costs 11 KiB. A VM process unmaps
its program code after the boot ([0047](0047-code-that-has-done-its-work.md)). The part of the program
that stays mapped, because it is writable, grows by less than 3 KiB.

The client for registries, the confined downloads and `kiln image pull` add 153 KiB, from 9,205 to
9,358 KiB. `kiln-registry` is built at level `z`.

**Rejected.**

- *EROFS.* It is simpler to write, and it was designed for this purpose. However, it is read-only.
  The guest would need a second disk with a file system of its own and overlayfs above both. Two more
  layers would be in the path of each file, the free space would need a separate configuration, and
  some programs behave differently on overlayfs.
- *One disk per layer.* Images with a common base would share it in the cache and in memory. A guest
  would need up to 127 disks, and overlayfs again.
- *A shared directory for the root file system.* Each access to a file would leave the guest, and
  snapshots and migration depend on the host directory.
- *The agent in the converted disk.* Each new version of the agent would invalidate the store.
- *Existing libraries.* The Rust crates for registries, such as `oci-client`, need an asynchronous
  runtime, which this repository excludes ([0007](0007-crates-and-dependencies.md)). The requests are
  few: a token, a manifest and blobs.
- *A download of the kernel at the first use.* The first start would need a second server, and could
  fail for reasons that have nothing to do with the image.

**Known limits.**

- Two images with a common base occupy the space of the base twice, in the store and in memory.
- A file that a later layer replaces occupies storage until the end of the conversion.
- Directories with more than one block have no hash index, so a lookup in a directory with many
  thousand files is slower than after `mke2fs`.
- A real-time signal cannot be the stop signal of a program. Such images need `systemd` as process 1,
  which this init process does not replace.
- `kiln run` can attach to a program once, at its start. `kiln attach` attaches to a running program
  of a background VM ([0225](0225-clients-of-a-running-program.md)).
- Kiln configures only the first automatic or userspace network, not tap devices.
- Certificates of the client are not supported, and neither are SOCKS proxies.
- A registry on a loopback address cannot use TLS.
- Signatures of images are not verified. A digest in the name, `IMAGE@sha256:…`, fixes the content.
