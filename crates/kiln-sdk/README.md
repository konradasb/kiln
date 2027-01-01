# kiln-sdk

Rust SDK for Kiln virtual machines.

**Used by** the `kiln` commands, and by programs that control VMs · **Works on** Linux and macOS
(local VMs need Linux, remote VMs do not) · **No `unsafe`**

## The problem

A program that controls VMs can run the `kiln` command, or send requests to the API of each VM. The
command starts a new process for each operation, and its output has to be parsed. The API is faster,
but some of its features are difficult to use without a library, because they pass open files over a
Unix socket.

The difference is measurable. A child of a running VM runs 4.48 ms after the program sends the API
request, compared with 7.51 ms after the start of the command `kiln fork`. (Medians of 30 runs with
a guest of 512 MiB, on an Intel Pentium J5040.)

`kiln-sdk` provides the whole API as Rust functions with typed parameters, results and errors:

```rust
let (client, mut process) = Client::launch(&mut Command::new("kiln"), Path::new("/run/web.sock"))?;
let vm = client.create(&CreateVm::new(spec).started())?;
client.create_snapshot(&vm.name, Path::new("/snapshots/1"), &SnapshotOptions::default())?;
client.delete(&vm.name)?;
```

The commands of the `kiln` program use the same crate. There are also SDKs for [Go](../../sdk/go),
[Python](../../sdk/python) and [TypeScript](../../sdk/typescript).

## Background: one process per VM

Kiln has no daemon. Each VM runs in a process of its own, and this process serves the API of the VM
on a Unix socket. A client is therefore connected to a single VM. A program with ten VMs has ten
clients.

The API is HTTP/1.1 with JSON documents. Two properties of Unix sockets are important for it:

- **Access control.** The permissions of the socket file determine who can connect.
- **Open files.** A process can send open files over a Unix socket (`SCM_RIGHTS`). The receiver can
  use the file even if it could not open the file itself.

Kiln needs the second property because a running VM process is confined and cannot open files. If
the guest compromises the process, the process still has access only to the files of its VM. For a
snapshot, a fork or a new device, the client must therefore open the files.

## How it works

```mermaid
flowchart LR
    program["program<br>with kiln-sdk"]
    subgraph host["same host"]
        api["VM process"]
        agent["kiln-agent<br>in the guest"]
    end
    subgraph other["other host"]
        expose["kiln expose"] --> vm2["VM process"]
    end
    program -->|"Unix socket:<br>requests and open files"| api
    program -->|"vsock socket:<br>commands and files"| agent
    program -->|"mutual TLS:<br>requests, commands and files"| expose
    program -->|"TLS and an access token"| gateway["gateway of<br>another system"]
    gateway --> vm2
```

**Requests.** Each request uses a new connection, which takes a few microseconds. A persistent
connection can be closed by the server between two requests, and the client would not know whether
to repeat the second. All requests except snapshots and forks are idempotent, so a program can
repeat them after an error.

**Launches.** `Client::launch` starts `kiln serve` with a random ID, and waits for a response with this
ID. If another process gets the socket first, the launch fails.

**Snapshots.** The client creates the directory and the files, and sends the open files with the
request. The VM process writes to them. After an error, the client removes them.

**Forks.** Each child needs its own sockets, overlays and tap devices. The client creates them,
sends them with the request and removes what the children do not use after all. If no response
arrives, the client also deletes the children that may exist. Another program may have replaced
their sockets by then, so the client compares the files of the sockets first. The parent is paused
only while the VM process creates the children, not while the client creates the files.

**New networks.** `create_networks` runs `kiln network create`, which creates networks and sends
their open files over a socket. They can be passed to a fork or added to a running VM. A network
exists until its files are closed, so nothing remains after the caller is killed.

**Consoles and events.** These connections remain open. A console is an ordinary socket, so a
program can wait for it together with other files. The events are an iterator.

**Remote VMs.** With the feature `tls`, `Client::remote` connects to `kiln expose` on another host.
The requests are the same. TCP cannot carry open files, so a remote VM sends a snapshot as a stream
in the response, and neither forks nor new devices are available.

**Gateways.** A platform with many VMs can place its own gateway in front of them.
`Client::remote_with_token` sends an access token with each request, including those that become a
console or a connection to the guest. The address can be a URL with a path, such as
`https://gateway.example/team`. The path precedes that of the API, so one host can serve many VMs.
The token does not leave the client except over TLS to this host: the client accepts no `http://`
URL, follows no redirection, and prints the token neither in errors nor in `Debug` output.

**The guest.** `connect_to_guest` opens a connection to a program in the guest. `GuestAgent` runs
commands, copies files and connects to TCP servers with [`kiln-agent`](../kiln-agent). Both retry until
the guest has booted.
They use the vsock socket of the VM. The methods `connect_to_guest` and `guest_agent` of a client
use the API instead, and therefore also work with a VM on another host.

All functions block the calling thread. The crate needs no async runtime, and several threads can
share a client. `with_cancellation` connects a client to a file, such as a pipe or a `signalfd`.
When this file becomes readable, all requests of the client end. A cancelled snapshot leaves no
files, and a VM that was paused for it resumes.

## How it fails

Every error of Kiln has a stable code, such as `KILN-E0302`, which `Error::code` returns. The codes
are listed in [docs/errors.md](../../docs/errors.md). The other errors concern the connection:

| Error | Meaning | Did the operation take place? |
|---|---|---|
| `Problem` | Kiln refused the request | no |
| `NotConnected`, `HostNotReached` | the VM process does not exist, or the host is not reachable | no |
| `AccessDenied` | a gateway refused the access token | no |
| `Interrupted` | the connection ended before the response | unknown |
| `TimedOut` | the time limit of the client expired | unknown |
| `Cancelled` | the program cancelled the request | unknown, except for a snapshot: no |
| `InvalidResponse` | the server is not Kiln, or its version is too new | unknown |

The client treats responses as untrusted, because a guest may have compromised the VM process. A
response is limited to 16 MiB. File names from a guest cannot refer to files outside the destination
of a copy.

A client accepts unknown fields in a response, so it also works with a newer Kiln.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Rust | this crate | no | `api_client`, which sends JSON text |
| Go | yes | separate project, `firecracker-go-sdk` | no |
| Python, TypeScript | yes | no | no |
| Types for requests and responses | yes | Go only | no |
| Error codes | yes | no | no |

All three have an HTTP API on a Unix socket with an OpenAPI document, from which clients can be
generated.

## Code map

| File | Contents |
|---|---|
| `client.rs` | the client, and the requests for the VM lifecycle |
| `client/requests.rs` | the exchange of requests and responses, and the conversion of their documents |
| `client/snapshots.rs`, `client/dumps.rs`, `client/forks.rs`, `client/devices.rs`, `client/disk_layers.rs` | requests that pass open files |
| `client/device_removal.rs` | the removal of devices from a running VM |
| `client/migrations.rs` | the migration of a VM between two clients |
| `client/guests.rs` | connections to the guest over the API |
| `children.rs`, `snapshot_options.rs` | the parameters and results of these requests |
| `fork_files.rs`, `device_files.rs` | functions that open the files of a child and of a new device |
| `overlay_use.rs` | new overlays that several requests use at the same time |
| `disk_server.rs`, `back_end.rs` | the first connection of a new disk to its disk server, and of a new vhost-user device to its back end |
| `new_networks.rs` | networks from the `kiln` program |
| `launch.rs` | the start of a `kiln` process |
| `created_socket.rs` | the sockets of children, which a cleanup must not confuse with later ones |
| `exchange.rs`, `exchange/body.rs` | the HTTP request, and the parser of the response and its body |
| `endpoint.rs`, `endpoint/` | connections over Unix sockets and TLS, remote addresses and access tokens |
| `client/output_stream.rs` | the output of a snapshot or a crash dump from another host |
| `timed_stream.rs` | streams with a deadline and a cancellation |
| `events.rs` | the event iterator |
| `vsock.rs`, `guest_agent.rs` | connections to the guest, and the client of the agent |
| `guest_agent/running_command.rs` | the events, input and signals of a command in the guest |
| `guest_agent/connection.rs` | connections to TCP servers in the guest |
| `error.rs` | the errors and their codes |

[`kiln-api`](../kiln-api) and [`kiln-spec`](../kiln-spec) contain the types of the documents.

## Tests

```bash
cargo test -p kiln-sdk --features tls
cargo run -p kiln-sdk --example run_vm -- vmlinux rootfs.ext4
```

- The unit tests use the API server of `kiln-api` with simulated VMs, a real `kiln expose` gateway,
  a simulated gateway with access tokens, and servers that send invalid responses. Property tests
  parse arbitrary bytes.
- `tests/real_kiln.rs` boots, saves, restores and forks Linux guests. It requires KVM.
- The examples in the documentation are compiled as tests.

## Decisions

- [0026](../../docs/decisions/0026-the-rust-sdk.md): the design of the SDK
- [0033](../../docs/decisions/0033-clients-of-a-console.md): several clients of one console
- [0074](../../docs/decisions/0074-the-guest-agent.md): the guest agent
- [0109](../../docs/decisions/0109-remote-clients-in-the-rust-sdk.md): clients for VMs on other
  hosts
- [0226](../../docs/decisions/0226-access-tokens-for-remote-clients.md): access tokens and gateways
- [0118](../../docs/decisions/0118-vsock-over-the-api.md): vsock connections over the API
- [0198](../../docs/decisions/0198-connections-to-tcp-ports-of-the-guest.md): connections to TCP ports
  of the guest
- [0199](../../docs/decisions/0199-size-limits-for-guest-data.md): size limits for guest data
- [0141](../../docs/decisions/0141-deferred-signals.md): cancellation of requests
- [0270](../../docs/decisions/0270-ownership-of-processes-and-sockets-in-the-sdks.md): ownership of
  processes and sockets
- [0280](../../docs/decisions/0280-kills-and-overlays-of-concurrent-sdk-calls.md): kills through
  wrappers, and shared new overlays
