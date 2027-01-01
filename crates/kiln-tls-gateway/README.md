# kiln-tls-gateway

Mutual TLS gateway from TCP to the API socket of a VM.

**Used by** `kiln expose` · **No `unsafe`**

## The problem

The API of a VM is served on a Unix socket, which other hosts cannot reach. Serving it over TCP in
the VM process would have two disadvantages:

- The private key of the host would be in the memory of a process that runs a guest. A guest that
  compromised the process could read the key.
- The TLS implementation, which parses input from unknown network peers, would run beside guest
  memory. It would also need more system calls than the VM process may make.

The gateway is therefore a process of its own, between the network and the socket. The TLS
implementation makes the `kiln` binary 0.9 MB larger.

## Background: TLS and file descriptors

A **TLS connection** starts with a handshake, in which the peers agree on keys and prove their
identity. In mutual TLS, both present a certificate. [`kiln-tls`](../kiln-tls/README.md) explains
this. After the handshake, data travels in encrypted records of up to 16 KiB.

**`poll`** is a system call that waits until one of many file descriptors is ready. A server that
never blocks on a single descriptor can serve all of its clients with one thread.

## How it works

```mermaid
flowchart LR
    C1[client] <-- "TLS 1.3 over TCP" --> G
    C2[client] <-- "TLS 1.3 over TCP" --> G
    subgraph P[process of kiln expose]
      G[Gateway]
    end
    G <-- "Unix socket, one connection per client" --> V[VM process]
    G -. "idle connection, to detect the exit" .-> V
```

`Gateway` does not wait itself. Its owner calls `poll` with `Gateway::files` and
`Gateway::timeout`, and then `Gateway::serve`, which moves all data that is ready.

**Forwarding.** The gateway decrypts and forwards bytes, and does not parse HTTP. Events, the
console and snapshot streams therefore need no support in the gateway. Open files cannot be passed
over TCP, so requests with files work only on the host of the VM.

**Admission.** A client gets a connection to the VM only after its certificate has been verified.
Each client is in one of these states:

```text
 connected ──── certificate verified ────▶ forwarding ──── VM closes ────▶ last data sent
     │                                        │                                  │
     └── 10 s without a handshake,            └── client disconnects             │
         or an invalid certificate                        │                      │
                     └───────────────▶ closed ◀───────────┴──────────────────────┘
```

**Backpressure.** The gateway reads from one side only after the other side has accepted all
previous data. A slow client therefore uses a bounded amount of memory, and slows down only its own
connection. Each client may move 16 pieces of 16 KiB before the next client gets its turn.

## How it fails

| Situation | Result |
|---|---|
| No process serves at the socket | `GatewayError::NoVm` |
| The address is in use, or is not an address of the host | `GatewayError::NotListening` |
| A certificate or key is unusable | `GatewayError::Credentials` |
| A client has no valid certificate | The connection is closed with a TLS alert, and a warning is logged |
| 48 clients are connected | A new client replaces the oldest one without a verified certificate or with all data of a closed connection, or else the oldest one that has accepted no data for 10 s; if there is none, new clients wait |
| The process has too many open files | All connections are closed, and clients can connect again |
| The VM closes a connection before it has read all data | The client still receives the last response, and the gateway discards the unread data |
| A client still sends when the VM closes the connection | The gateway sends the last response, and discards data from the client until the client closes the connection, for at most 2 s |
| The VM process exits | Clients have 10 s to receive the last data, and then `Gateway::serve` returns `VmPresence::Gone` |
| A client resets its connection | The connection to the VM is closed too, even while the VM accepts no data |
| The host of a client loses its power | TCP keepalive closes the connection after about 2 minutes |

## Comparison

| | Firecracker | Cloud Hypervisor | Kiln |
|---|---|---|---|
| API over a network | no, a Unix socket only | no, a Unix socket or D-Bus | TCP with mutual TLS |

With the other two VMMs, a separate proxy such as `socat` or Envoy has to provide this.

## Files, tests and decisions

- `gateway.rs`: the listener, the admission of clients and the detection of the VM's exit
- `connection.rs`: one client, its connection to the VM and the data between them
- `test_router.rs`: a simulated gateway with access tokens and several VMs, for tests of the clients

The unit tests use real sockets on the loopback interface, with clients that present no certificate,
send nothing, read nothing or disconnect. The fuzz target `fuzz/src/tls_gateway.rs` connects an
arbitrary client to an arbitrary VM, and compares the sent and received data.
`crates/kiln/tests/expose.rs` controls a Linux guest through the gateway. `kiln expose` confines the
process with seccomp and Landlock ([`kiln-confinement`](../kiln-confinement)).

- [0046: A separate process for the network API](../../docs/decisions/0046-the-api-over-a-network.md)
- [0098: Snapshot stream as the HTTP response](../../docs/decisions/0098-snapshot-stream-as-http-response.md)
