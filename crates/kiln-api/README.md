# kiln-api

HTTP API of a VM: OpenAPI document, routes and server.

**Used by** the VM process, `kiln serve`, and the client library `kiln-sdk`, which shares the types
of the documents · **Works on** Linux and macOS (the server is only used on Linux) · **No `unsafe`**

## The problem

A VMM is controlled by other programs: they create VMs, pause them, and take snapshots. The control
path must not add much to the operations, some of which take a fraction of a millisecond. A request
to pause a VM of Kiln takes 0.22 ms, compared with 0.30 ms for Firecracker 1.19.0 and 1.55 ms for
Cloud Hypervisor 55.0. (Medians of 30 runs on an Intel Pentium J5040, from the connection to the
complete response.)

The same process also runs an untrusted guest. This has two consequences for the API:

- If the guest compromises the process, it must not gain access to files. The process is therefore
  not permitted to open any, but a snapshot has to be written to new files.
- A client that connects and never reads its response must not delay anything else.

## Background: an API on a Unix socket

A Unix socket is a socket with a path in the file system. Only processes on the same host can
connect to it, and the permissions of the socket file determine which users can. The API of each VMM
discussed here is HTTP over such a socket, so any HTTP client works:

```sh
curl --unix-socket vm.sock http://kiln/v1/vms/web
```

Unix sockets have a feature that TCP lacks: a process can attach open files to the bytes that it
sends (`SCM_RIGHTS`). The kernel then gives the receiver access to the same open files, even if the
receiver could not open the paths itself.

## How it works

```mermaid
flowchart LR
    client["client:<br>kiln, an SDK, curl"]
    subgraph process["VM process, control thread"]
        connection["connection:<br>non-blocking"] --> http["HTTP parser"]
        http --> routes["table of routes"]
        routes --> service["VmService:<br>the VM"]
    end
    routes -.->|generates| document["OpenAPI document"]
    client <-->|"requests, open files"| connection
```

**No thread of its own.** The control thread of the VM process owns the VM and also serves the API.
It waits in a single `poll` call for the API sockets, the VM and signals. A request is executed
directly, without messages between threads. All sockets are non-blocking, so a slow client only
delays itself.

**One table of routes.** An entry contains the method, the path, the types of the documents and the
description of an operation. The server uses the table to find the operation of a request. The
[OpenAPI document](../../docs/openapi.json) is generated from the same table and the same Rust
types. The documentation therefore cannot differ from the implementation, and the models of the
Python and TypeScript SDKs are generated from this document.

**Files from the client.** For a snapshot, a fork or a new device, the client opens the files and
sends them with the request. The JSON document refers to each file by its position:

```json
{ "state": { "fd": 0 }, "memory": { "fd": 1 } }
```

**Three kinds of long responses.** Most responses are sent at once. These are not:

- **A snapshot** is written by another thread. The response follows when the snapshot is complete.
  If the client disconnects, the snapshot is cancelled.
- **Events** are sent as Server-Sent Events for as long as the VM exists. The log keeps the last
  events, so a client that reconnects receives the ones that it missed.
- **A console** is no longer HTTP. After the response, the connection carries the input and the
  output of the guest's serial port. Connections to the vsock device of the guest and connections of
  a debugger are handed over in the same way.

**Postponed requests.** A request that pauses the guest can have to wait for a slow memory server.
The server then keeps the request, answers the other clients, and repeats the request until the
guest is paused. See [0235](../../docs/decisions/0235-pauses-that-wait-for-memory.md).

The program with the VM implements the trait `VmService`. The crate itself has no knowledge of KVM,
so its tests and those of the SDK run on any platform with a simulated service.

## How it fails

An error response is a JSON document in the format of RFC 9457:

```json
{
  "type": "https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0302",
  "title": "No VM has this name",
  "status": 404,
  "code": "KILN-E0302",
  "detail": "VM `web` does not exist"
}
```

The code is stable. `pointer` contains the position of an invalid field in the request, and `fix`
contains a solution.

The limits protect the VM process from its clients:

| Limit | Value | Beyond the limit |
|---|---|---|
| Connections | 64 | further clients wait |
| Connections without a time limit | 40 | while there are more, the server closes those whose client has kept it waiting for 2 s |
| Event streams | 40 | error |
| Requests that wait for a pause | 16 | error |
| Requests of one client in a row | 4 | the other clients and the VM are served first |
| Time for all clients in a row | 10 ms for connections, 10 ms for new clients | the VM is served first |
| Request line and headers | 16 KiB, 64 headers | error, and the connection is closed |
| Body | 1 MiB | error, and the connection is closed |
| Open files | 253 for each request | the connection is closed |

If the server cannot accept a client, for example at the limit of open files of the process, it
closes the other connections, and tries again after 100 ms. A snapshot whose client loses its
connection in this way is cancelled, so the next one can start.

After an error that ends the connection, the server discards the rest of the request for up to 2 s.
Otherwise a client that is still sending would fail before it reads the error.

The parser refuses everything that the API does not need, such as chunked bodies and contradictory
lengths. The parser for the request line and the headers is the crate `httparse`.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Thread for the API | none, the control thread | `fc_api` | `http-server` |
| HTTP parser | `httparse` | `micro_http` | `micro_http` |
| OpenAPI document | generated from the code | written by hand | written by hand |
| Creation of a VM | one request | one request for each component, then `InstanceStart` | `vm.create`, then `vm.boot` |
| Errors | code, position, fix | message | list of messages |
| Events | event stream | no | file, or D-Bus signals in a build with this feature |
| Snapshot files | opened by the client | opened by the VMM | opened by the VMM |
| Maximum request body | 1 MiB | 50 KiB by default | 4 MiB |

## Code map

| File | Contents |
|---|---|
| `server.rs` | the listening socket and the set of connections |
| `connection.rs`, `connection/snapshots.rs` | the state of a connection, and its wait for a snapshot |
| `http.rs` | the request parser and the response encoder |
| `routes.rs`, `routes/table.rs`, `routes/operations.rs` | the operations, their descriptions and their execution |
| `request_span.rs` | the [trace](../../docs/tracing.md) span of a request |
| `openapi.rs` | the generator of the OpenAPI document |
| `vm_service.rs` | the trait for the program with the VM |
| `documents.rs`, `documents/create_vm.rs`, `live_changes.rs`, `new_devices.rs`, `snapshots.rs`, `forks.rs`, `migrations.rs` | the types of the requests and responses |
| `passed_files.rs` | the files that arrive with a request |
| `event_log.rs`, `event_stream.rs`, `upgraded_connection.rs` | events, consoles, vsock connections, debuggers and migrations |
| `problem.rs` | error responses and the HTTP status of each error code |
| `features.rs` | the names of the features of a Kiln process |
| `simulated_service.rs` | a service without a real VM, for tests |

[docs/api.md](../../docs/api.md) is the guide for users of the API.

## Tests

```bash
cargo test -p kiln-api
cargo xtask fuzz api
```

- The tests use real sockets and the simulated service. They cover pipelined and partial requests,
  slow, numerous and disconnected clients, and requests with missing files.
- Property tests parse arbitrary bytes and modified requests, and a fuzz target covers the whole
  server.
- One test compares `docs/openapi.json` with the generated document. Others check that `docs/api.md`
  contains every operation and `docs/INTERFACE.md` every feature.

## Decisions

- [0024](../../docs/decisions/0024-the-api-server.md): the API server
- [0040](../../docs/decisions/0040-events-of-a-vm.md): events
- [0041](../../docs/decisions/0041-version-and-features.md): version and features
- [0046](../../docs/decisions/0046-the-api-over-a-network.md): the API over a network
- [0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md): file descriptors in place
  of paths
- [0281](../../docs/decisions/0281-many-clients-of-the-api.md): many clients of the API
