# 0189: OpenTelemetry tracing

**Context.** A platform that starts a VM for a request has traces of its own programs, but not of
Kiln. It cannot see whether a slow start is due to the kernel, the snapshot or the host. Neither
Firecracker 1.19.0 nor Cloud Hypervisor 55.0 supports OpenTelemetry. Firecracker can log each
function call, and Cloud Hypervisor can write the phases of the boot to a JSON file. Both need a
special build. The log of Kiln also had only a format for people, and one rate limit for all
messages, so that a noisy device could hide the warnings of the others.

**Choice.**

- **OTLP over HTTP in the JSON encoding.** Collectors accept it on the same port as protocol buffers.
  Kiln already contains `serde_json` and an HTTP parser, so there is no new dependency. The standard
  variables `OTEL_…` configure it.
- **A confined process for the export.** No thread of a VM may connect to anything, and this remains
  so. The exporter is a fork of the VM process from before the first thread. Its seccomp filter
  permits only stream sockets, and Landlock only the port of the collector.
- **A socket as the queue.** Each thread writes a completed span as one packet, without waiting. The
  kernel limits the queue. A full queue loses spans, and never delays a VM. The VM process needs no
  thread, no buffer and no new system call. An operation takes 1.4 µs longer with a span, and
  1.3 ns longer if tracing is off (arm64 Linux VM on a Mac, fastest of 20 series).
- **Forked VMs share the exporter**, because they inherit the socket. The exporter ends after the
  last of them.
- **Only requests cause spans.** The caller's context arrives in the header `traceparent` or in the
  variable `TRACEPARENT`. A guest that reboots or panics causes none, so it cannot flood the
  collector.
- **Spans contain no details**: no spec, path, command or error message, only the error code.
- **The header is not in the OpenAPI document.** It applies to all requests, and clients that are
  generated from the document would have it as a parameter of each function.
- **A JSON format for the log**, with the IDs of the current span.
- **A rate limit for each place in the code**, in the logger. The file and the line of a message
  identify the place. No device can forget the limit, and the number of places is limited by the
  program. After 10 messages at once, a place can log one per minute, and the number of suppressed
  messages follows.

**Rejected.**

- **The crates of the OpenTelemetry project.** They need an asynchronous runtime or an HTTP client,
  and dozens of further crates, for a format of about 80 lines.
- **A thread for the export.** It would need sockets for the internet in the process of the guest,
  and does not survive a fork.
- **An exporter outside the jail.** It would need the paths and the network of the host, and a way
  into each jail. A collector on a Unix socket has the same effect.
- **Execution of `kiln` again as the exporter.** A jail contains no programs.
- **TLS to the collector.** The process of a VM should have no credentials, and a collector on the
  host can add TLS.
- **Traces of the guest.** The guest can export its own.

**macOS.** The exporter is a fork there too, before the VM process and its helper for forks. Three
points differ:

- macOS has no `SOCK_SEQPACKET`, so the packets are datagrams.
- `poll`, `kqueue` and a blocking `recv` do not return when the last sender of a datagram socket
  ends (macOS 26.5). The exporter would then remain forever. All senders therefore also hold one end
  of a pipe, whose other end reports `POLLHUP`.
- A sandbox profile permits only connections to the collector, and also limits the path of a Unix
  socket, which Landlock does not.

**Consequences.** The headers for a collector are in the memory of the VM process, from which a
compromised guest can read them. The guide recommends a local collector without credentials. The
exporter is one more process for each VM with tracing. The guide is [tracing.md](../tracing.md).
