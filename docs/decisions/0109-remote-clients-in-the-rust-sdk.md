# 0109: Remote clients in the Rust SDK

**Context.** `kiln expose` serves the API over TCP with mutual TLS
([0046](0046-the-api-over-a-network.md)), but only generic HTTP clients could use it. The Rust SDK
connected to Unix sockets only.

**Choice.**

- **`Client::remote(address, credentials)` returns the same `Client`.** Requests, events, the
  console and snapshots have the same methods for a VM on this host and on another one. The
  credentials are three PEM files: a certificate, its key, and the authority that signs host
  certificates.
- **Snapshots arrive in the response** ([0098](0098-snapshot-stream-as-http-response.md)).
  `create_snapshot` stores the stream as a directory on the client's host. `stream_snapshot` copies
  it to the output, and verifies it up to its `end` record. Otherwise a snapshot that failed halfway
  would look like a success.
- **Requests that send open files fail with `FilesNotSent`** before anything is created: forks,
  working sets and paths such as `/dev/fd/5`.
- **The console stays a `UnixStream`.** For a remote VM, a thread relays between TLS and one end of
  a pair of sockets. Users wait for the console with `poll` and clone it for a second thread, and a
  TLS connection supports neither.
- **The client trusts only the given authority**, not those of the operating system. Any public
  authority could otherwise vouch for a host that controls VMs.
  [0226](0226-access-tokens-for-remote-clients.md) makes an exception for gateways.
- **TLS is the Cargo feature `tls`, off by default.** `ring` needs a C compiler, which users of
  local VMs should not need. `cargo xtask check` compiles the SDK without the feature.
- **One crate, `kiln-tls`, configures both ends**, so that the TLS version and the algorithms are
  still chosen in one place.

**Rejected.**

- *A separate type for remote clients.* Programs would have to be written twice, although only the
  requests with open files differ.
- *A relay thread for every connection.* All code after the connection could then use `UnixStream`.
  However, TLS 1.3 reports a refused client certificate only with the first response, and the relay
  would turn that error into a plain end of the connection.

**Consequence.** `Client::socket` returns an `Option`, because a remote client has no socket.

**Known limits.**

- A client whose certificate is refused gets the error `Interrupted`, with the TLS alert as its
  cause, or only `connection reset` if the host closes the connection first.
- The vsock of a remote guest was not reachable, and neither was its agent.
  [0118](0118-vsock-over-the-api.md) removes this limit.

The command line ([0110](0110-url-of-a-remote-vm-in-commands.md)) and the other SDKs
([0111](0111-remote-clients-in-the-other-sdks.md)) have remote clients too.
