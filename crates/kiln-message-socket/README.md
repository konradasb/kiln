# kiln-message-socket

Connections for JSON messages and open files to programs on the same host.

**Used by** `kiln-paging`, `kiln-served-image`, `kiln-content-server`, `kiln-memory-protocol`,
`kiln-disk-protocol` and `kiln-block` · **Linux only** · **No `unsafe`**

## The problem

Kiln can get the content of a VM from a program of the user, such as a
[memory server](../../docs/memory-server-protocol.md). A guest waits for this program, which can
have bugs, crash or stop responding. Kiln must detect each of these cases, and must never wait
without a time limit.

## How it works

A connection is a *Unix domain socket* of the type `SOCK_SEQPACKET`. Unlike a TCP connection, it
transfers packets instead of a stream of bytes. One packet is one message, so the receiver does not
have to find the end of a message.

- **A message is a JSON object of at most 64 KiB.** Authors can write the other program in any
  language, and can read the messages while debugging.
- **A message can carry an open file.** The kernel gives the receiver a descriptor of its own, even
  for a file that the receiver could not open itself. Large data therefore stays in files.
- **Sending never blocks.** If the socket buffer is full, the message stays in a queue. The caller
  waits for the events that `awaited` returns, and calls `flush` again. `send_now` bypasses the
  queue, and can attach a file.
- **Receiving never blocks.** `receive` returns nothing if no message has arrived.
- **A server receives no files.** `receive_without_files` ignores the files of a message, and the
  kernel does not open them.

Only `connect`, `wait_within` and `flush_within` wait, each with a time limit. That of `connect`
limits the wait for a program that listens, but does not accept connections. `connect_now` fails
immediately in this case. It needs fewer system calls, so a confined thread can use it to connect
again.

## How it fails

| Case | Error |
|---|---|
| The other program has ended | `Closed`, after its last messages |
| A packet is not a valid message | `Invalid`, with the position in the JSON |
| A message has more than one file | `SeveralFiles`, and all of them are closed |
| A packet is too long, or the socket fails | `Connection` |
| A passed descriptor is not a connection | `NotAConnection` |

An error message from the other program can reach a terminal. `displayable` replaces its
control characters with spaces, and truncates it to 500 characters.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `MessageSocket`, with its send queue |
| `connecting.rs` | the connection to a path, and the check of a passed connection |
| `listener.rs` | the other side, for tests and examples, with the feature `listener` |

## Tests

```bash
cargo test -p kiln-message-socket
```

The tests use real sockets. They cover a full socket buffer, a connection that closes with unread
messages, and invalid packets.

## Design decisions

- [0053](../../docs/decisions/0053-the-memory-server-protocol.md): JSON in packets, and files
  instead of data
