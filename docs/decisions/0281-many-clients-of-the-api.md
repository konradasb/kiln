# 0281: Many clients of the API

**Context.** The control thread of a VM process serves the API, and also the events of the VM and
the signals of the host. [0024](0024-the-api-server.md) limits the connections to 64 and the size of
a request, but nothing limited the time of a client:

- Clients that connected, sent a request and connected again kept the thread in the API server. With
  8 such threads, one call of the server lasted for the whole test of 3 s (simulated VM, Apple
  silicon). The process handled no event of the VM during this time.
- 64 clients that sent nothing, read nothing or followed the events blocked all others, and
  `kiln stop` waited forever.
- A client that sent an invalid request with a large body often received `EPIPE` instead of the
  reason, because the server closed the connection before it had read the body.

**Choice.**

- **The server returns after a limited time.** It answers at most 4 requests of a client in a row,
  and begins with no other client after 10 ms. The next call continues with the clients that had no
  turn. In the test above, the longest call lasted 10 to 34 ms.
- **Clients have a time limit only while there are more than 40 connections.** The server then
  closes those that have kept it waiting for 2 s, the longest wait first, until 40 are left. A client
  keeps the server waiting if its request is incomplete, or if it does not accept a response or an
  event. Single bytes do not extend the time.
- **40 is less than the 48 clients of `kiln expose`.** Idle clients of the gateway thus lose their
  places too. *Update:* the gateway now has more places, and reserves some of them
  ([0285](0285-reserved-places-in-the-gateway.md)).
- **At most 40 event streams and 16 requests that wait for a pause** are served at once. Both can
  last for a long time without a fault of the client, so they have no time limit. Together they
  leave 8 connections for other requests. A further one receives status 503 with `KILN-E0104`.
- **After the refusal of a malformed or too large request, the server discards the rest of it** for
  up to 2 s, so that the client can read the reason.

**Rejected.**

- *A time limit for every connection.* A person who types a request, or a client with a pool of
  connections, harms nobody while there are few connections.
- *A thread for the API.* Each operation needs the VM, which the control thread owns. A further
  thread would need memory in each of many VM processes, and a system call filter.
- *Reserved connections for certain requests.* The server knows the request only after it has
  accepted the connection and read from it.
- *A new error code.* The cause is a lack of a resource, and the request can be repeated, as with the
  other causes of `KILN-E0104`.

**Consequences.**

- With 64 silent clients, a new one waits for up to 2 s. If more silent clients wait in the queue of
  the socket, it waits for 2 s for each 24 of them.
- A client that reads events too slowly can lose its connection. It can continue after the last event
  that it has received.
- A process with access to the socket can still delay other clients. It can also stop the VM, so this
  is no new ability.
