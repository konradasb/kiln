# 0285: Reserved places in the gateway

**Context.** `kiln expose` accepted at most 48 clients
([0046](0046-the-api-over-a-network.md)). Each stream, such as a console, a command in the guest or
a connection of `kiln forward`, is a client of its own, and can last for days. 48 of them occupied
all places, and the next `kiln stop` waited until one of them ended. A single `kiln forward` can
have up to 256 connections.

The API server behind the gateway does not have this problem. A connection that changes its protocol
leaves the server, and [0281](0281-many-clients-of-the-api.md) limits the others.

The gateway had a second problem: it waited for the VM process to accept each new connection. If
this process was suspended and its accept queue full, the gateway served no client at all on Linux.
On macOS, it disconnected the new client.

**Choice.**

- **The gateway connects up to 320 clients to the VM. 64 of these places are for clients that have
  had theirs for less than 10 s.** If all places are occupied, and more than 256 clients are older,
  a new client replaces the older one that has transferred no data for the longest time. Otherwise,
  the new client waits. Each of the 64 recent clients ends or exceeds 10 s, so the wait has a limit.
- **64 more clients can perform their handshake or wait for a place.** They are counted separately,
  so a client can only replace a connected one after the gateway has verified its certificate. A
  flood of connections without a certificate disconnects nobody who has one.
- **A replaced client receives no `close_notify` alert**, so it does not take incomplete data for
  complete. The gateway logs a warning.
- **The gateway does not wait for the VM process.** If the accept queue is full, the client waits,
  and the gateway repeats the attempt every 100 ms.
- **The limits are lower if the process can have fewer open files**, in the same proportions. A
  client needs two. `kiln expose` first raises its limit to the maximum that the host permits.
- **The gateway looks only at the connections that are ready.** Attempts to read from every socket
  needed several system calls for each idle client, whenever any client sent data.

**Rejected.**

- *Recognition of streams by their HTTP requests.* The gateway would need an HTTP parser for data
  from the network, and a change for each new kind of stream. The duration of a connection is the
  property that matters.
- *Only a higher limit.* It changes the number of streams that block the others, and nothing else.
- *A limit for each client certificate.* A certificate grants full access, so its holder can stop
  the VM anyway. Many installations use one certificate for all clients, and a limit for each would
  be another low limit for all of them.
- *A time limit for idle streams.* A console that is idle for days harms nobody while there are
  places.

**Consequences.**

- With more than 256 long streams, a new client can end one of them. Before, all of the streams
  continued, and the new client waited.
- A request that takes longer than 10 s, such as a large snapshot, counts as a long stream. It is
  replaced only if all others have transferred data more recently.
- A gateway with 320 idle clients had 12 MB of resident memory (Apple silicon).
