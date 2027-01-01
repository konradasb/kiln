# Traces and logs

Kiln exports OpenTelemetry traces of its operations. A trace shows why a request was slow, across
all programs that worked on it. Kiln's spans become children of the span of your program:

```text
start-sandbox                     your program
└─ kiln run                       the command
   └─ POST /v1/vms                the process of the VM
      └─ vm.create
         ├─ boot_files.check
         ├─ vm.assemble
         │  └─ vcpus.create
         └─ boot_files.load
```

The export is off by default. Kiln then creates no spans, no thread and no process for it.

## Example with Jaeger

[Jaeger](https://www.jaegertracing.io) stores and shows traces. These commands were tested with
Jaeger 2.23.0:

```sh
docker run --detach --name jaeger --publish 127.0.0.1:16686:16686 \
  --publish 127.0.0.1:4318:4318 jaegertracing/jaeger:2.23.0

export OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
kiln run --detach --name web -f web.toml
kiln pause web
```

The traces are at <http://127.0.0.1:16686>, under the service `kiln`. Every collector that accepts
OTLP over HTTP works in the same way, such as the OpenTelemetry Collector with its receiver `otlp`.

## Cost

A command that exports spans starts a second process, which sends them after the command has
returned. A slow collector therefore delays neither the command nor the VM.

| Command | Export off | To a file | To an HTTP collector on the same host |
|---|---:|---:|---:|
| `kiln run --detach` | 12.6 ms | 13.5 ms | 13.4 ms |
| `kiln fork`, second fork of a VM | 10.1 ms | 10.8 ms | 10.9 ms |
| `kiln snapshot restore` | 17.2 ms | 19.6 ms | 21.2 ms |

These are medians of 20 interleaved runs with a guest of 256 MiB (Apple M4, macOS 26.5). With
`OTEL_TRACES_SAMPLER=always_off`, the times did not differ from those without the variables by more
than two series without them.

## Trace context

Kiln accepts the context of a trace in the format of
[W3C Trace Context](https://www.w3.org/TR/trace-context/), such as
`00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01`:

| Client | Context |
|---|---|
| Command line | Environment variable `TRACEPARENT` |
| [API](api.md) | HTTP header `traceparent` |
| Go | `client.WithTraceContext(traceparent)` |
| Python | `client.with_trace_context(traceparent)` |
| TypeScript | `client.withTraceContext(traceparent)` |
| Rust | `client.with_trace_context(traceparent)` |

The functions of the SDKs return a client for the same process, which adds the header to its
requests. The propagator of the OpenTelemetry SDK for your language returns the context in this
format. In Python:

```python
from opentelemetry import propagate

context = {}
propagate.inject(context)
client.with_trace_context(context.get("traceparent", "")).pause("web")
```

- **Without a context**, each command and each request that changes something begins a trace of its
  own. A request that only reads, such as `GET /v1/metrics`, has no span then.
- **The decision of the caller applies.** If the last field of the context is `00`, the caller does
  not record the trace, and Kiln does not either.
- **An invalid context is ignored.** The operation is not affected.

## Configuration

The environment of the `kiln` process selects the destination, with the
[standard variables](https://opentelemetry.io/docs/specs/otel/protocol/exporter/) of OpenTelemetry. A
VM keeps the settings of the command that started it:

| Variable | Meaning |
|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The collector. Kiln adds `/v1/traces` to an HTTP address |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | The same for traces only, with the complete path |
| `OTEL_TRACES_EXPORTER` | `otlp` turns the export on without an address, to `http://localhost:4318`. `none` turns it off |
| `OTEL_EXPORTER_OTLP_HEADERS` | Additional headers, as `name=value,name=value` with percent-encoding |
| `OTEL_EXPORTER_OTLP_TIMEOUT` | Time limit for a batch in milliseconds, including retries. The default is 10,000, the maximum 5 minutes |
| `OTEL_SERVICE_NAME` | Name of the service. The default is `kiln` |
| `OTEL_RESOURCE_ATTRIBUTES` | Attributes of all spans, such as `host.name=a,deployment.environment.name=test` |
| `OTEL_TRACES_SAMPLER` | `parentbased_always_on`, the default, or `always_off` |
| `OTEL_SDK_DISABLED` | `true` turns the export off |

`…_HEADERS`, `…_TIMEOUT` and `…_PROTOCOL` also exist with `TRACES` in the name, such as
`OTEL_EXPORTER_OTLP_TRACES_HEADERS`. An invalid setting causes a warning, and the VM runs without the
export.

An endpoint is one of these addresses:

| Address | Destination |
|---|---|
| `http://HOST:PORT` | A collector on the network |
| `unix:///run/collector.sock` | A collector on this host that listens on a Unix socket |
| `file:///var/log/kiln/spans.jsonl` | A file. Each line is an OTLP request, the format that the receiver `otlpjsonfile` of the OpenTelemetry Collector reads |

- **`https` is not supported.** Run a collector on the host, which forwards the spans over TLS.
- **The encoding is JSON**, even if `OTEL_EXPORTER_OTLP_PROTOCOL` is `http/protobuf`, because
  collectors accept both on the same port. `grpc` is an error.
- **The headers can contain a credential.** Only the exporter reads them, in a process without a
  guest. The VM process removes them from its memory before the guest starts.

### In a jail

`kiln jail` passes the variables on. Paths are those in the [jail](jail.md), and the network of a jail
is empty unless you configure one. Use a socket or a file in the root directory, which must belong to
the user of the jail:

```sh
install -o 61001 -m 600 /dev/null /srv/web/spans.jsonl
OTEL_EXPORTER_OTLP_ENDPOINT=file:///spans.jsonl kiln jail --root /srv/web --user 61001
```

## Spans

| Span | Operation |
|---|---|
| `kiln run`, `kiln pause`, … | A command that changes a VM or works in its guest |
| `POST /v1/vms/{vm}/pause`, … | A request to the API, including hotplug, dumps and migrations |
| `vm.create`, `vm.restore` | The check of the request, and the creation of the VM. The response follows |
| `vm.assemble`, `vcpus.create` | The devices and vCPUs, after the response |
| `boot_files.check`, `boot_files.prepare`, `boot_files.load` | The kernel and the initramfs. The guest is already running during the load |
| `vm.start`, `vm.pause`, `vm.resume`, `vm.shut_down` | The change of the state |
| `memory.read_ahead` | The working set of a restored VM |
| `snapshot.capture` | The pause of the guest for a snapshot, a dump or a migration |
| `snapshot.copy_memory` | A copy of the memory while the guest runs |
| `snapshot.write`, `dump.write`, `migration.send` | The transfer of the state and the remaining memory |
| `snapshot.write_memory`, `snapshot.write_disks`, `snapshot.sync` | The parts of a snapshot in files |
| `disk.merge_layers` | The merge of disk layers without a path. The guest runs during the merge |
| `device.create` | The creation of an added [device](hotplug.md#devices) on the host. A running guest continues in the meantime. The span includes the start of the file server for a shared directory, the handshake with the back end of a vhost-user device, the mapping of the image of a pmem device, and the allocation of all guest memory for the first PCI device of the host |
| `device.plug` | The connection of an added device to the guest. A running guest is paused for it, so the span includes the pause and the resumption of the vCPUs |
| `device.connect` | The part of `device.plug` in which the device is connected to the PCI bus and the guest is notified |
| `device.request_removal` | The notification of the guest that it is to release a device |
| `migration.hand_over` | The start of the VM at the destination |
| `vm.fork`, `vm.create_child` | The fork in the parent, and the creation of each child in its own process |

- **A failed operation** has the status `Error`. The span of a request has the
  [error code](errors.md) in `error.type`.
- **Attributes** are `kiln.vm.name`, and `http.request.method`, `http.route` and
  `http.response.status_code` of a request. Spans contain neither the spec nor commands, paths or
  error messages, because these can contain secrets.
- **The response of the guest to hotplug has no span.** The request to add a device ends when the
  guest is notified, and the request to remove one likewise. The guest detects or releases the device
  afterwards. The span `kiln device` of a removal includes this time, because the command waits for
  the guest.
- **The guest has no spans.** Only requests cause spans, so a guest cannot create any. The names of
  the spans can change in a minor release.

## Lost spans

A separate process, `kiln-trace`, sends the spans in batches, once per second. It exits after the
last batch, when the VM and all its forks have ended. A VM never waits for this process:

- If the collector does not respond, the exporter retries the batch until the timeout, and then
  discards it.
- In the meantime, a queue holds the next spans. Its size is that of a socket buffer of the host, a
  few hundred spans by default. If the queue is full, Kiln discards the span.

Both cause a warning in Kiln's log with the number of lost spans.

The exporter resolves the host name of the collector once, when the process of the VM starts.
Afterwards, its confinement permits no DNS queries. If the collector moves to another IP address,
the later spans of the VM and of its forks are lost. For VMs that run for a long time, use an IP
address that does not change, or a collector on the same host with a `unix://` address.

## Logs

Kiln writes its own log to standard error, or to `kiln.log` for a background VM. A line has the
level, the name of the VM and the message, such as `warn: web: …`. Messages before the creation of
the VM have no name, nor have those of `kiln run` in a terminal.

`--log-format json` or `KILN_LOG_FORMAT=json` writes a JSON object per line, for tools such as Loki
or Elasticsearch:

```json
{"time":"2026-12-26T18:49:04.601Z","level":"warn","target":"kiln_block::task::served_queue","message":"…","vm":"web","trace_id":"4bf92f3577b34da6a3ce929d0e0e4736","span_id":"00f067aa0ba902b7"}
```

| Field | Content |
|---|---|
| `time` | Time in UTC |
| `level` | `error`, `warn`, `info`, `debug` or `trace` |
| `target` | Module of Kiln, or `kiln` for the result of a command |
| `message` | Message. It can contain text from the guest |
| `vm` | Name of the VM, in the process of a VM |
| `trace_id`, `span_id` | Current span, if the message belongs to a request with a trace |
| `code`, `fix` | [Error code](errors.md) and solution of a failure |
| `suppressed` | Number of messages that the rate limit has suppressed |

- **A line is always one message.** Control characters in a message are escaped in both formats, and
  a message has at most 2 KiB. A guest can therefore not forge an entry.
- **A rate limit applies to each place in the code** that logs messages, because a guest can cause
  warnings. Each place can log 10 messages at once, and then one per minute. After 1,000
  messages, it can log one per hour, so that the log stays small over months. Kiln then logs a
  summary such as `37 similar messages of kiln_block::task::served_queue suppressed`, with an
  example. The summary comes with the next warning after this interval, or at the end of the
  process. The limit does not apply to the levels `info`, `debug` and `trace`.
- **A crash of Kiln itself** is reported as text in both formats.

## Internals

| Crate | Content |
|---|---|
| [`kiln-trace`](../crates/kiln-trace/README.md) | the spans |
| [`kiln-trace-exporter`](../crates/kiln-trace-exporter/README.md) | the process that sends them |

Decision records:

- [0189](decisions/0189-opentelemetry-tracing.md): OpenTelemetry tracing
