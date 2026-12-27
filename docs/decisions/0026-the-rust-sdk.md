# 0026: The Rust SDK

**Context.** `kiln-sdk` is the library through which Rust programs use Kiln, including the command
line. Firecracker has no Rust client. Cloud Hypervisor has a small crate, `api_client`, used by
`ch-remote`: it sends a command and a JSON string.

**Choice.**

- **Blocking functions.** Most calls take a few milliseconds, and the command line needs nothing
  more. A program with an async runtime already has somewhere to run blocking calls, and a program
  without one does not have to add one.
- **One connection per request.** Connecting to a Unix socket is cheap. A persistent connection can
  drop between two requests, which leaves it unknown whether the last request completed. A client is
  therefore only a path and a timeout, and threads can share it.
- **Shared types from `kiln-api` and `kiln-spec`**, with no copies. The client sends exactly what
  the server accepts.
- **The client ignores unknown fields, and the server rejects them.** A client therefore understands
  a newer Kiln, and no mistake in a request goes unnoticed. An unknown value in an enum field, such
  as a new state, is still an error, so such an addition needs a separate field.
- **Responses are untrusted.** A guest may have compromised the process that sends them. Response
  size is limited, a request can have a deadline that slowly arriving bytes do not extend, and a
  name cannot expand into more than one path component.
- **`Client::launch` takes a `Command`**, so the caller controls the rest of the process: its user,
  files and output. It returns once the socket accepts connections.
- **`connect_to_guest` retries** while a port is closed, because otherwise every program that waits
  for a guest port would have to implement the retry itself.

- **`Client::fork` creates the files of the children** (added for 0.3): their sockets and overlays,
  and it opens their tap devices. It takes the same description of a child as the Go, Python and
  TypeScript SDKs, and removes what no VM uses in the end. `Client::fork_with_files` takes open
  files instead. The command line needs it, because it also creates networks and does not trust what
  the process of the parent reports. Both use the functions in `fork_files`. Tap devices are in a
  crate of their own, `kiln-tap`, so that the SDK does not depend on the network device.

**Later.** `Client::events` follows a VM's events ([decision 0040](0040-events-of-a-vm.md)).
