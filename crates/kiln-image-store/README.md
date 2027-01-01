# kiln-image-store

Store of converted container images, which confined processes download and create.

**Used by** `kiln-command-line` · **Works on** Linux and [macOS](#macos) · **`unsafe`** in
`process.rs`, for the fork, and in `process/macos/system_calls.rs`

## The problem

[`kiln-oci-image`](../kiln-oci-image/README.md) converts a container image to a disk. Three problems
remain for a program that starts VMs from images:

- **The image is untrusted, and its layers are compressed.** Decompression libraries have had
  exploitable bugs. `kiln` runs with the rights of the user or of root, and an exploit in its
  process would have them too.
- **A conversion takes up to a few seconds.** It should happen once, and not for each VM.
- **Several commands run at the same time**, and each of them can be killed at any time. No VM may
  start from an incomplete disk.
- **A download needs the network and the password of the user.** Code that decompresses an untrusted
  layer must have neither.

## Background: the locks of Linux

- **`flock`** locks a whole file. The lock belongs to the *open file description*, which a forked
  process shares. The kernel releases it when the last process closes the file, also after
  `SIGKILL`.
- **`F_OFD_SETLK`** locks a range of bytes for an open file description. The range does not have to
  exist, so one empty file can contain any number of locks.

Both are advisory: they only affect programs that request a lock.

## How it works

```mermaid
sequenceDiagram
    participant C as kiln image import
    participant S as store
    participant P as confined process
    C->>C: read the index and the manifest, open the layers
    C->>S: lock the image
    C->>S: create partial-PID-0
    C->>P: fork, with the open files
    P->>P: confine itself
    P->>S: decompress, check the digests, write the disk
    P-->>C: exit code, message
    C->>S: fsync, rename to sha256-DIGEST-vN.ext4
```

### The confined processes

A conversion is a fork, like the [exporter of traces](../kiln-trace-exporter/README.md). It has the
open files of the layers and the disk, and a pipe for an error message. The pipe also replaces its
standard streams, so the process cannot write to the terminal of the user. Before it reads a layer,
it gives up everything else. A download has more rights, but it decompresses nothing:

| Limit | Conversion | Download |
|---|---|---|
| System calls on x86-64 | 32. None of them opens a file, creates a socket or starts a program | 49. None of them opens a file for writing or starts a program |
| Paths, through Landlock | none | reading `/etc/hosts` and `/etc/resolv.conf` |
| Network | none | TCP connections, and UDP for the resolution of names |

These limits apply to both:

| Limit | Value |
|---|---|
| Capabilities | none |
| CPU time | 60 minutes, for all threads together |
| Memory | 2 GiB |
| Size of a file | 1100 GiB |

The parent waits for the exit code, and escapes the message before it prints it. If the user presses
Ctrl-C, the parent kills the process. If the parent itself is killed, the kernel kills the process
too (`PR_SET_PDEATHSIG`).

The index, the manifest and the headers of an archive are read in the parent. These are JSON
documents and tar headers with a limited size, and their parsers contain no unsafe code.

#### macOS

The processes have the same tasks and the same values of the limits. Their enforcement differs:

| Limit | Linux | macOS |
|---|---|---|
| Files, network, programs | seccomp and Landlock | a [sandbox profile](../kiln-confinement/README.md#macos) |
| Resolution of names | UDP and two files | a connection to `mDNSResponder` |
| Capabilities | none | does not apply |
| CPU time, size of a file | the kernel | the kernel |
| Memory | the kernel (`RLIMIT_DATA`) | the parent reads the memory in use every 100 ms, and kills the process above the limit |
| End of the parent | a signal (`PR_SET_PDEATHSIG`) | a thread waits for it, and ends the process |

A system call that the profile denies fails, but does not end the process.

#### Archives

An archive from a pipe, or a compressed one, is first written to a temporary file without a name. A
second confined process does this.

### A download

`kiln image pull` and `kiln run` use three processes, one after the other, with the client of
[`kiln-registry`](../kiln-registry/README.md):

```mermaid
sequenceDiagram
    participant C as command
    participant S as store
    participant D as downloads
    participant P as conversion
    C->>C: read the credentials
    C->>D: name, credentials
    D-->>C: manifest, configuration, token
    C->>S: lock the image, and stop if it exists
    C->>S: open and lock a file for each layer
    C->>D: a new process, with the open files
    D->>D: download the missing parts, and check the layers
    D-->>C: result
    C->>P: a new process, with the same files
    P->>S: check the layers again, write the disk
    C->>S: remove the files of the layers
```

- **The lock comes between the two downloads,** because only the manifest identifies the image.
  Concurrent commands therefore download the layers once.
- **A result is a JSON document in a `memfd`,** or in shared memory on macOS, because it can contain a
  token, which must not reach a disk. The command limits its size, and checks the documents like those of an archive.
- **The progress is the size of the files.** The command reads it while it waits for the process.
- **An interrupted download can be continued by a later command.** The files of the layers then stay in
  the store, with the digest as their name. Their content is untrusted: the next download verifies it
  from the start. The files are kept for 24 hours after the last write, and at most 8 GiB of them. Each
  import, pull and removal applies these limits.

### The files

| File | Contents |
|---|---|
| `sha256-DIGEST-vN.ext4` | the disk of an image, read-only. `N` is the version of the format |
| `sha256-DIGEST-vN.json` | the size of the disk, the time of the import, and the configuration of the image |
| `names.json` | the names, and the digest of the image that each belongs to |
| `lock` | an empty file for the locks; on macOS, also `lock-of-images` |
| `partial-*` | disks that are being written |
| `layer-sha256-DIGEST` | layers that are being downloaded, or whose download was interrupted |

- **A disk with its final name is complete.** It gets the name after `fsync`, with a rename.
- **Each image has a lock** for its conversion: the byte of `lock` at a position from the digest. A
  second command waits for the first, and then finds the image.
- **The store has a lock** for all changes of names and files, which take milliseconds. It is the
  first byte.
- **A partial file has a lock of its own**, which its processes hold. The next conversion or removal
  deletes partial files without this lock.
- **The file of a layer has a lock** while a command uses it. Another command that needs the same layer
  for another image downloads the layer to a file without a name.
- **A running VM locks its disk** ([`kiln-image`](../kiln-image/README.md)), so `remove` recognizes
  a disk in use, also by a VM of another user.
- **A command that creates a VM locks the disk too**, until the VM is recorded. `remove` locks the
  disk before it searches the records of VMs, so it cannot miss a new VM.

## How it fails

| Case | Result |
|---|---|
| The missing parts of the layers are larger than the free storage | Kiln removes the layers of other interrupted downloads. If the storage is still not sufficient, the download does not start |
| The registry fails, or denies access | The errors of [`kiln-registry`](../kiln-registry/README.md#how-it-fails). The next command continues the download |
| The registry sends wrong content | `WrongDigest`. No file remains |
| The file of a layer was changed or damaged | The layer is downloaded again. After a change during the conversion, the pull fails, and no file remains |
| The storage is full | The import fails, and removes its file and the layers of interrupted downloads. The error names the variable `KILN_IMAGES` |
| `SIGKILL`, or a crash of the host | A partial disk remains, and the next conversion removes it. The next command continues the download of the layers |
| The image exploits a bug, or the process has one | The kernel kills the process. The import fails and names the signal |
| The image needs too much time or memory | The import fails |
| The user removes a disk | The image is no longer in the list. A new import creates the same disk |
| The storage is full, and the user removes an image | The disk is removed before the new names are written, which need storage |
| `names.json` is damaged | All commands fail before they start a download. The error says to remove the file |
| The user removes `names.json` | The images have no names, but still their digests |
| The user removes the whole directory during an import | The import fails |
| A disk has the wrong size, or its record is damaged or missing | The commands warn of the image, and do not use it. A new import or pull replaces the disk, and `remove` removes it |

Kiln does not check the content of a disk again. The user who owns the store can change it.

## Compared with Firecracker and Cloud Hypervisor

Neither has a store for images.

## Code map

| File | Contents |
|---|---|
| `store.rs` | `ImageStore`: add, list and find images |
| `store/removal.rs` | the removal of images and of abandoned files |
| `store/disk_lock.rs` | the locks on disks, which running VMs have too |
| `store/record.rs`, `store/names.rs` | the documents, and the names of files |
| `store/partial_file.rs`, `store/locks.rs` | files that are being written, and the locks |
| `store/partial_layer.rs` | the files of layers, and the limits for interrupted downloads |
| `source.rs` | the import from an archive, a directory or a pipe |
| `pull.rs` | the download from a registry |
| `process.rs` | the fork, its limits, and its result |
| `process/linux.rs` | the confinement on Linux, the end of the process, and memory for a result |
| `process/macos.rs` | the same for macOS, and the check of the memory |
| `process/macos/system_calls.rs` | shared memory for a result, and the memory that a process uses |
| `error.rs` | errors and their codes |

## Tests

```bash
cargo test -p kiln-image-store    # on Linux or macOS
```

- `process/tests.rs` runs forbidden actions in a confined process, and work that exceeds a limit.
  Those in `process/linux.rs` and `process/macos.rs` cover the mechanisms of each system.
- `store/tests.rs` imports one image from several threads, removes files in all orders, and
  simulates commands that were killed. `store/tests/layers.rs` continues interrupted downloads.
- `crates/kiln/tests/container_images/` runs the commands, also with invalid images, signals and a
  registry in the test process. It needs no guest.
- `crates/kiln/tests/background/container_images.rs` starts a VM with the disk of an image.
- `crates/kiln/tests/run_on_macos/images.rs` pulls an image from a registry in the test, and runs its
  program on a Mac.

## Design decisions

- [0200](../../docs/decisions/0200-oci-images.md): images as ext4 disks, the store and the confined
  process
- [0241](../../docs/decisions/0241-continued-image-downloads.md): downloads that a later command
  continues
- [0266](../../docs/decisions/0266-container-images-on-macos.md): the processes on macOS
- [0291](../../docs/decisions/0291-removal-of-images-during-other-commands.md): the removal of images
  during other commands
