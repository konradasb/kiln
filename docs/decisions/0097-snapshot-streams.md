# 0097: Snapshot streams

**Context.** A snapshot directory needs random access: `state` is written last, pages of zeros are
holes in `memory`, and each file has a name. A pipe or a socket has none of that. Without a stream
format, sending a snapshot to another host or to object storage takes a full copy on a local disk
first, and the VM is paused until that copy is durable. Firecracker users ask for the same in #6030.

**Choice.** A stream format of its own, described in
[snapshot-format.md](../snapshot-format.md#streams). It contains the same files as the directory,
one after another, as JSON lines that are each followed by their data.

- **`state` comes first.** The receiver then knows the size of the memory and the files that follow,
  and can refuse the snapshot before it has stored anything.
- **One CRC-32 at the end covers everything before it.** It detects a stream that is cut off or
  damaged, including its headers. A stream without the last line is incomplete.
- **Blocks of zeros are omitted.** The unit is 4 KiB, the page size of the guest.
- **The VM process writes to the client's open file directly**, like the files in
  [0050](0050-who-opens-the-files-of-a-snapshot.md). The output is a pipe, a stream socket or a
  regular file.
- **The output is non-blocking while Kiln writes to it.** Otherwise, a reader that has stopped
  reading would block the loader thread, and a cancelled snapshot could not release the VM.
- **`snapshot.path` also accepts a stream**: a regular file, a named pipe or `/dev/fd/N`
  ([0093](0093-file-descriptors-in-place-of-paths.md)). The memory goes directly into the memory of
  the new guest.
- **A direct restore needs a full snapshot in which each disk has a `temporary_overlay`.** The
  content of such a disk becomes an unnamed file beside the overlay, and ends with the VM. A disk
  with an `overlay` still needs its file after the VM has ended, and Kiln would have to choose a
  permanent place for it.
- **`kiln snapshot receive` stores any stream as a directory**, which then has all features of
  a snapshot directory, such as lazy restore and incremental chains.

**Measurement.** Timed by a script on an Intel Pentium J5040 server, with a 512 MiB guest whose
stream is 243 MiB long. Each number is the median of 10 runs of the command:

| Command | Time |
|---|---:|
| `kiln snapshot create web DIRECTORY` | 1,012 ms |
| `kiln snapshot create web - \| cat >/dev/null` | 499 ms |
| `kiln snapshot restore --load eager DIRECTORY`, from the page cache | 107 ms |
| `kiln snapshot restore - < FILE`, from the page cache | 598 ms |

The update below makes the two stream commands more than twice as fast.

**Rejected.**

- *A tar archive of the directory.* A tar header has the size of its file, so the holes of the
  memory would have to be known in advance, and the sparse extensions differ between programs. A tar
  archive has no checksum of its content either.
- *A checksum for each block.* It would find damage earlier, but needs a second mechanism for a
  missing end.
- *`vmsplice`, to pass pages without a copy.* The pipe would refer to the guest's pages, which
  change as soon as the VM resumes.

**Known limits.**

- The response `201` means that the output has accepted the whole stream, not that the reader has
  stored it. The reader has to report that itself.
- The process that restores a stream does nothing else until the stream has ended. To give up on a
  sender that has stalled, end the process or close the sender's end of the pipe.
- The stream is not encrypted. Pass it through `ssh` or TLS on a network.
- `kiln snapshot restore -` forwards a stream from a pipe through a second pipe, because the command
  reads the name of the VM from it before the process of the VM exists.

**Update of 25 December 2026: faster streams.** The guest is paused until the output has accepted
the stream, so the speed of the writing thread is part of the guest's downtime. Three changes:

- **The crate `crc32fast` computes the checksum,** with the carry-less multiplication of x86-64 CPUs
  and the CRC-32 instructions of aarch64 CPUs. It replaces a table-based implementation of our own.
  The stream format does not change. The crate is small, has one dependency (`cfg-if`, which Kiln
  already had), and contains the `unsafe` code that Kiln would otherwise need itself. It must be
  built for speed: with the size-optimized profile of other dependencies, the instructions are not
  inlined, and a restore from a file took 367 ms instead of 239 ms.
- **Pipes with a stream have a capacity of 1 MiB** instead of 64 KiB, if the host allows it. The two
  processes then wait for each other less often.
- **The VM process reads a stream in a file directly.** Only a stream from a pipe still passes
  through the process of the command.

Medians of 30 interleaved runs on the J5040 server, with a 512 MiB guest whose stream is 242 MiB
long. The files are on a tmpfs. The 95% intervals are at most 13 ms wide:

| Command | Before | After |
|---|---:|---:|
| `kiln snapshot create web - \| cat >/dev/null` | 507 ms | 231 ms |
| `kiln snapshot create web - >FILE` | 493 ms | 273 ms |
| `kiln snapshot restore - <FILE` | 596 ms | 240 ms |
| `cat FILE \| kiln snapshot restore -` | 602 ms | 291 ms |
