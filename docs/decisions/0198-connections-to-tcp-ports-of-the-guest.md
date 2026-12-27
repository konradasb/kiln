# 0198: Connections to TCP ports of the guest

**Context.** Many guests run a server, such as a function, a database or a notebook. Without a
network card, only programs that listen on vsock were reachable from the host. Common servers do not
support vsock. The function service in `examples` therefore started `nc` in the guest for each
request, with a shell script that ended all processes at the correct time. `nc` cannot end only one
direction of a connection without losing the other one.

**Choice.** The guest agent opens the connection.

- **A new request of the protocol,** `{"connect": {"port": 8080}}`. The agent connects to
  `127.0.0.1`, then to `::1`, and responds with a message of the new kind 9. It connects to no other
  address, so it gives the host no access to the network of the guest.
- **Data stays in messages.** The host sends messages of kind 4, and the agent messages of kind 5, as
  for a command. An empty message marks the end of one direction, and the other direction continues.
- **The end of the vsock connection is not the end of the data.** If the host leaves without the
  empty message, the agent resets the connection of the server. If the VM ends or the server resets
  its connection, the client receives an error. A truncated upload or download is therefore never
  complete for either side.
- **The agent does not wait for a server.** It refuses a closed port with the reason `port-closed`.
  The SDKs repeat the request every 20 ms within their time limit for the agent, because a server
  often starts after the agent.
- **Streams of each language:** `Read` and `Write` in Rust, `net.Conn` in Go, an object like a
  `socket` in Python, and a `Duplex` in TypeScript. The HTTP clients of the standard libraries can use
  them.
- **`kiln forward` listens on `127.0.0.1` of the host,** and opens one connection of the agent for each
  client. It supports at most 256 connections, which is the limit of the agent.
- **Earlier agents refuse the request** as `invalid-request`, because they do not know it. Clients
  report this as `KILN-E0909`, and not as an invalid request. `kiln forward` requests port 0 at its
  start, which is never open, to find such an agent before the first client connects.

**The guest is untrusted.** The host allocates memory for one message of at most 64 KiB at a time,
and reads the next one only when the program has consumed it. All steps before the connection share
one time limit. Closing a connection waits at most 10 s for a server that reads nothing.

**Rejected.**

- *Raw bytes after the response,* with the shutdown of the vsock connection as the end of one
  direction. The API of a remote VM uses TLS, whose relays cannot end only one direction. In
  addition, a stopped VM and a complete response look the same.
- *`nc` in the guest.* It starts processes for each connection, is missing in many images, and its
  options differ between implementations.
- *A request of the API.* The VMM would have to parse messages of the guest. It already connects
  clients to any vsock port, which is sufficient.
- *A network card with a published port.* It needs passt or root on the host, and an address in the
  guest. It remains the correct choice for a server that others reach over the network.
- *Activation of the loopback interface by the agent.* Each init system does this, and a guest with
  its own init process may leave it off on purpose. The documentation names the requirement.

**Consequences.**

- An agent accepts 256 connections in total, including commands and copies.
- A restored VM or a clone has no connections, as for all vsock connections.
- UDP and Unix sockets are not supported.
