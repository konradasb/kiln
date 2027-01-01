# kiln-file-copy

File and directory copies between host and guest, with an untrusted sender.

**Used by** `kiln-sdk` (host), `kiln-agent` (guest) · **Linux and macOS** · **One `unsafe` call, in `closing.rs`**

## The problem

`kiln cp` copies files between the host and a running guest, without a network or a password:

```bash
kiln cp config.toml web:/etc/app/     # to the guest
kiln cp web:/var/log/app ./logs       # from the guest
```

The second direction is dangerous. The user of `kiln cp` often has more privileges on the host than
the guest should ever have, and the guest decides what it sends. A malicious guest could answer with
a file named `../../.ssh/authorized_keys`. Vulnerabilities of this kind have a name, *path
traversal*, and affect many programs that unpack archives.

## Background: two ways out of a directory

**Names.** A path such as `../x` leaves the destination directory, and so does `/etc/x`.

**Symbolic links.** The sender first sends a link `logs` that points to `/etc`, and then a file
`logs/passwd`. Each name is harmless on its own. A receiver that follows the link writes to
`/etc/passwd`. A check of the path before the write is not sufficient, because the link can be
created between check and write.

## How it works

The sender walks through the directory tree and sends a sequence of entries: directory, file or
link, each with its path, and the content of files in between. The receiver creates them one after
another:

```mermaid
flowchart LR
    tree["files"] --> send["send"]
    send -->|"entry, content, entry, …"| destination["Destination"]
    destination --> check{"valid name,<br>no link in the path?"}
    check -->|yes| create["create the entry"]
    check -->|no| stop["stop with an error"]
```

- **A path is a list of names,** not a string. Each name must be a single component: not empty, not
  `.` or `..`, and without `/`.
- **Each directory of a path is opened separately,** relative to the previous one, with the flag
  `O_NOFOLLOW`. If a component is a link, the kernel returns an error. Check and use are the same
  operation, so nothing can change between them.
- **The sender opens files in the same way.** The guest agent sends as root, and another user of the
  guest could otherwise replace a directory by a link during the copy. The copy would then contain
  files that this user cannot read.
- **The path of the destination can contain links.** A caller without special rights needs no check.
  The guest agent receives as root, so it opens this path one directory after another too. It follows
  a link of root, such as `/var/run`. It follows a link of another user only to a directory of this
  user.
- **Existing files are removed and created again,** never opened for writing. The receiver therefore
  does not write through an existing link, or to a device.
- **Setuid, setgid and sticky bits are not copied.** The other permission bits are.
- **The size of a copy can be limited.** The content of all files counts, and 4 KiB for each entry in a
  directory, so that a guest cannot use all inodes with empty files.

**The same code runs on both sides.** Which side receives depends only on the direction of the copy.

**Differences from `cp`.** Owners and modification times are not copied. A link as the source of the
copy is followed, and links within a directory are copied as links. As with `cp`, an existing
destination directory receives the copy under its original name.

## How it fails

Each error names the file and the operation. The copy stops at the first error, and files that were
already copied remain.

- **An invalid name,** or a path through a link: an error, and nothing is written outside the
  destination.
- **A link of another user** in the path of a destination in the guest, to a directory that does not
  belong to this user: an error, before anything is written. The path of the target works.
- **A socket, device or pipe** in the source: an error, because these have no content.
- **A name that is not valid UTF-8:** an error, because the protocol transfers names as JSON.
- **More data than the maximum size:** an error. The content up to the limit remains.
- **A directory at the destination of a file:** an error. The directory is not replaced.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 have no guest agent, and cannot copy files. Their users
run an SSH server in the guest.

## Code map

| File | Contents |
|---|---|
| `source.rs` | `send`, which reads files |
| `destination.rs` | `Destination`, which creates files |
| `named_directory.rs` | the directory of the destination, with a check of the links in its path |
| `closing.rs` | the end of the writes to a file, with its error |
| `lib.rs` | the errors |

[`kiln-agent-protocol`](../kiln-agent-protocol) defines the messages. The Go, Python and TypeScript
SDKs contain their own implementations of both sides.

## Tests

```bash
cargo test -p kiln-file-copy
```

The tests copy a tree and compare the result, send a file through a link that was sent before it,
replace existing files, replace a directory by a link during its copy, and use links of another user
in the path of the destination. A property test sends arbitrary names, and checks that nothing is
created outside the destination.

## Design decisions

- [0074](../../docs/decisions/0074-the-guest-agent.md): the guest agent and its protocol, and why
  the copy does not use `tar`
- [0305](../../docs/decisions/0305-links-in-copy-destinations.md): links in the path of the
  destination
- [0199](../../docs/decisions/0199-size-limits-for-guest-data.md): the maximum size of a copy
