# 0118: vsock connections over the API

**Context.** `kiln expose` forwards the API socket of a VM ([0046](0046-the-api-over-a-network.md)).
The vsock socket is a separate Unix socket of the host. `kiln exec`, `kiln cp` and
`connect_to_guest` therefore did not work with a remote VM.

**Choice.**

- **`GET /v1/vms/{vm}/vsock` upgrades its connection to the protocol `kiln-vsock`.** After that, the
  connection is equivalent to one to the vsock socket: the client sends `connect PORT`, and receives
  `connected` or `refused` with a reason ([0016](0016-vsock-on-unix-sockets.md)). `kiln expose`
  forwards it like any other request.
- **The vsock device receives the connection itself.** The control thread puts the socket into a
  queue of the device, and wakes the device task. No thread copies data, and no path is opened, so
  the confinement of the process does not change.
- **At most 128 connections wait for the driver of the guest**, as many as in the backlog of the
  vsock socket. Further clients receive `refused too-many-connections`.
- **The SDKs offer the two functions on the client**: `connect_to_guest` and `guest_agent` in Rust,
  `DialGuest` and `Agent` in Go, `connect_to_guest` and `agent` in Python, and `connectToGuest` and
  `agent` in TypeScript. They work for local and remote VMs.
- **`kiln exec` and `kiln cp` accept the URL of a remote VM.** For a VM on the same host, they still
  use the vsock socket, because the process of an older VM can lack the new request. The exception
  is a vsock socket that was passed as a file descriptor, whose path is unknown.
- **The feature `vsock.api`** announces the request, and the version of the API becomes 1.3.

**Rejected.**

- *The port in the path of the request, and a refusal as an HTTP error.* This saves one round trip.
  However, the device would have to write HTTP responses, and each client library would need a
  second implementation of the refusals.
- *A second address of `kiln expose` for the vsock socket.* It would need its own firewall rule and
  its own option in every command.
- *An API request that runs a command.* The VM process would have to implement the agent protocol,
  which parses data from the guest.

**Consequence.** A client certificate also grants access to the guest agent, which runs commands as
root in the guest. The certificate already gave access to the console and to the whole guest memory.

**Known limits.**

- A connection to a remote guest needs one round trip for TCP, one for TLS, one for the upgrade and
  one for the port.
- In the Python SDK, a shutdown of the writing half of the socket closes the connection to a remote
  guest. The relay thread does not implement a one-sided shutdown of TLS.
