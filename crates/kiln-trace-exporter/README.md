# kiln-trace-exporter

OTLP exporter for the trace spans of a VM, in a confined process.

**Used by** `kiln-command-line` · **Works on** Linux and macOS · **`unsafe`** in `process.rs`, for
the fork

## The problem

A collector for traces is a server on the network. The threads of a VM process are confined because a
guest may take them over, and none of them can create a connection. A slow collector must also not
delay a VM.

The usual libraries for OpenTelemetry in Rust need an asynchronous runtime, an HTTP client and
protocol buffers. This crate consists of about 1300 lines without the tests, and needs no additional
dependency.

## Background: OTLP

OTLP is the protocol between programs and collectors. A program sends batches of spans, each as a
`POST` request to `/v1/traces`. The body is a protocol buffer or, since version 1.0, the equivalent
JSON document. The environment variables `OTEL_…` configure the export in the same way in each
program ([guide](../../docs/tracing.md#configuration)).

## How it works

```mermaid
flowchart LR
    subgraph vm["VM process"]
        control["control thread"]
        loader["loader"]
    end
    child["forked VM"]
    subgraph exporter["exporter process"]
        loop["batches of 1 s<br>or 512 spans"]
    end
    control --> socket(["socket"])
    loader --> socket
    child --> socket
    socket --> loop
    loop -->|"HTTP, JSON"| collector["collector or file"]
```

- **The exporter is a fork, not a program.** A jail contains no programs. `start` forks the process
  before a guest runs. The function is `unsafe`, because the process must not have other threads.
- **The exporter is confined.** Its seccomp filter permits 33 system calls, and a Landlock rule
  permits connections only to the port of the collector. It has no capabilities. On macOS, a sandbox
  profile permits only connections to the port or the Unix socket of the collector.
- **It ends by itself** when all senders have closed the socket: the VM process and the children of
  its forks. It then exports the last batch. It blocks all signals, because a signal to all processes
  of a service must not discard this batch.
- **On macOS, a pipe reports the end of the senders.** macOS has no Unix sockets of the type
  `SOCK_SEQPACKET`, so the packets are datagrams. A process that waits for a datagram does not learn
  that all senders have closed the socket. The senders therefore also keep one end of a pipe open.
- **A batch is repeated** after a failed connection and after the statuses 429, 502, 503 and 504,
  until the timeout. The first wait is 200 ms, and each further one is twice as long.
- **The name of the collector is resolved once**, before the confinement.
- **Only the exporter reads the additional headers**, which can contain a credential. It then
  removes the environment variables that it does not need, as the VM process does
  ([0277](../../docs/decisions/0277-environment-of-vm-processes.md)).

## How it fails

- **The collector is missing.** After the timeout, the batch is lost, with a warning in the log. The
  queue in the socket fills in the meantime, and the VM process then drops spans.
- **An address of the collector does not answer**, for example its IPv6 address. Each address gets
  an equal share of the remaining timeout, so the batch still reaches the next one.
- **The configuration is invalid**, for example an `https` address. The command prints a warning,
  and continues without an export. Mistakes in the headers are an error in the log of the exporter.
- **A compromised VM process sends invalid packets.** The exporter ignores them. It checks each
  document, and never copies its text into an HTTP header.

## Compared with Firecracker and Cloud Hypervisor

Neither exports spans.

## Code map

| File | Contents |
|---|---|
| `process.rs` | the fork, and the receiving side of the socket |
| `process/linux.rs`, `process/macos.rs` | the socket and the confinement on each system |
| `settings.rs`, `variable_list.rs` | the environment variables |
| `endpoint.rs` | the addresses `http://`, `unix://` and `file://` |
| `export_loop.rs` | the batches |
| `document.rs` | the request in JSON |
| `delivery.rs` | the HTTP request, and its repetition |
| `connection.rs` | connections with a time limit |

## Tests

```bash
cargo test -p kiln-trace-exporter
```

- The unit tests export to a collector in the test process, which can refuse a request or not
  answer.
- `crates/kiln/tests/tracing.rs` runs the confined process, and needs no guest.
- `crates/kiln/tests/run_on_macos/traces.rs` checks the spans of a VM and its fork on a Mac.
- `crates/kiln/tests/background/tracing.rs` checks the spans of VMs and their forks.

## Design decisions

- [0189](../../docs/decisions/0189-opentelemetry-tracing.md): the process, the JSON encoding, and
  the missing support for TLS
