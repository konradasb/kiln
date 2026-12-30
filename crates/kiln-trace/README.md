# kiln-trace

Trace spans for the operations of a VM, in the data model of OpenTelemetry.

**Used by** `kiln-api`, `kiln-vmm`, `kiln-sdk`, `kiln-command-line`, `kiln-trace-exporter` · **No
`unsafe`**

## The problem

A platform that starts a sandbox for a request sees that the start took 300 ms, but not why: the
time can be in its scheduler, in the creation of the VM or in the loading of a snapshot. A trace
shows all parts of a request on one time axis, across programs. Kiln has to contribute its own
parts.

The code of Kiln that serves requests is also the code whose latency matters, so tracing must cost
nothing when it is off. An operation with a span then takes 1.3 ns longer. With an exporter, it takes
1.4 µs longer. (Fastest of 20 series on an arm64 Mac, in a Linux VM without load.)

## Background: traces

A **span** is an operation with a name, a start, an end and attributes. Each span knows its parent.
All spans of a request have the same random trace ID, and form a tree:

```text
start-sandbox                     the caller
└─ kiln run                       the command
   └─ POST /v1/vms                the process of the VM
      └─ vm.create
         ├─ vm.assemble
         └─ boot_files.load
```

Programs pass the **trace context** on to each other: the trace ID, the ID of the current span, and
whether the trace is recorded. W3C Trace Context defines the format, which the HTTP header
`traceparent` uses:

```text
00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01
   trace                            span             recorded
```

## How it works

- **A thread has a current span.** `Span::child` and `in_span` begin a child of it. Without a
  recorded trace, both return after a read of a thread-local variable.
- **Work that moves to another thread takes the context with it.** The loader of `kiln-vmm`, for
  example, receives the context together with each request.
- **A completed span is one packet.** The thread writes the span as a JSON document of at most 8 KiB
  to a Unix socket. The other end belongs to the [exporter](../kiln-trace-exporter/README.md), a
  process of its own.
- **The socket is the queue.** The kernel limits its size, and a `write` never waits. No thread and
  no buffer is necessary in the VM process, and the seccomp filters already permit `write`.
- **The children of a fork inherit the socket**, and record their own spans. On macOS, a pipe next to
  the socket tells the exporter when the last of these processes has ended.

## How it fails

- **The exporter is too slow, or has ended.** The span is lost. A warning in the log contains the
  number of lost spans.
- **A trace context is invalid.** It is ignored, as the standard requires. The operation succeeds.
- **The guest is untrusted.** Only requests begin spans, so a guest cannot create any. Names and
  attributes are chosen by Kiln, and contain neither the spec nor details of errors.

## Compared with Firecracker and Cloud Hypervisor

Neither supports OpenTelemetry. Firecracker 1.19.0 can log the entry and the exit of each function,
if it is compiled for that. Cloud Hypervisor 55.0 can write the phases of the boot to a JSON file in
its own format, but likewise only with a build option.

## Code map

| File | Contents |
|---|---|
| `context.rs` | `TraceContext`, and the format of `traceparent` |
| `span.rs` | `Span`, and the current span of each thread |
| `record.rs` | `SpanRecord`: a completed span, as a packet and in OTLP |
| `recorder.rs` | the socket to the exporter |
| `random.rs` | random IDs |
| `test_recorder.rs` | spans of the same process, for tests |

## Tests

```bash
cargo test -p kiln-trace
```

The unit tests check the inheritance of spans, the size limit of a packet and the encoding of OTLP. A
property test parses arbitrary trace contexts. The fuzz target `trace` parses arbitrary spans and trace
contexts. `crates/kiln/tests/tracing.rs` fills the socket.

## Design decisions

- [0189](../../docs/decisions/0189-opentelemetry-tracing.md): the format, the process of the
  exporter, and the operations with a span
