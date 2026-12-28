# 0111: Remote clients in the Go, Python and TypeScript SDKs

**Context.** The Rust SDK connects to VMs behind `kiln expose`
([0109](0109-remote-clients-in-the-rust-sdk.md)). The other SDKs connected to Unix sockets only.

**Choice.** The SDKs follow decision 0109, with the names of each language:

| | Go | Python | TypeScript |
|---|---|---|---|
| Constructor | `NewRemoteClient` | `Client.remote` | `Client.remote` |
| Unreachable host | `ErrNotConnected`, `ErrHostNotReached` | `NotConnectedError` | `NotConnectedError` |
| Request with open files | `ErrNotPossibleRemotely` | `NotPossibleRemotelyError` | `NotPossibleRemotelyError` |

- **The credentials are paths of three PEM files**, as in the Rust SDK, and not a TLS configuration.
  With a configuration of its own, a program could trust the authorities of the operating system by
  accident.
- **TLS comes from each standard library**, so the SDKs still have no dependencies.
- **Each SDK stores a snapshot stream as a directory itself.** The alternative,
  `kiln snapshot receive`, needs the `kiln` program, which exists only for Linux. The receivers
  check the order of the files, the position of each block and the checksum. The content of `state`
  is checked by the restore.
- **`streamSnapshot` in TypeScript returns the response itself**, for local and remote VMs. The
  reader verifies the stream. In Go and Python, the SDK verifies the stream while copying it to
  a file. Since [0226](0226-access-tokens-for-remote-clients.md), the stream of a remote VM is
  separate from the response.
- **The console is a `net.Conn` in Go and a `Socket` in TypeScript**, as for a local VM. In Python,
  a thread relays it to a Unix socket, for the reason given in 0109.

**Rejected.**

- *`SSLSocket` as the console in Python.* `select` does not see output that is already decrypted,
  and Python does not promise that two threads can use an `SSLSocket` at the same time.

**Consequence.** The TypeScript SDK requires Node.js 22.2 instead of 22.0, which added `zlib.crc32`.
`Client.socket` can be `None` in Python and `undefined` in TypeScript, but not for a process that
the program launched itself.

**Known limits.** The vsock of a remote guest was not reachable until
[0118](0118-vsock-over-the-api.md). As in 0109, a client whose certificate is refused learns that
only from its first request.
