# API guide

Each VM process serves an HTTP/1.1 API with JSON bodies on a Unix socket. The `kiln` command line is
a client of this API, and so are the SDKs. [`openapi.json`](openapi.json) describes every request
and every field, and `kiln config openapi` prints it for the installed version.

## First VM

`kiln serve` starts a process without a VM, and one request creates and starts the VM:

```sh
kiln serve --socket vm.sock &
curl --unix-socket vm.sock http://kiln/v1/vms --data-binary '{
  "spec": {
    "name": "web",
    "boot": { "kernel": "/images/vmlinux" },
    "memory": { "size": "1GiB" },
    "disks": [{ "path": "/images/web.ext4", "temporary_overlay": "/var/tmp" }]
  },
  "start": true
}'
```

- **The response contains the VM**: its state, its process ID, and the spec with every default
  filled in.
- **`spec` is the same document as a TOML file** for `kiln run -f` ([the
  spec](INTERFACE.md#the-spec)). [`vm.schema.json`](vm.schema.json) is its JSON Schema.
- **Paths are absolute**, and as the VM process sees them. In a [jail](jail.md), they are paths
  inside the jail. `/dev/fd/N` stands for [an open file that the client
  sends](INTERFACE.md#file-descriptors-in-place-of-paths).
- **The host in the URL is ignored.** `kiln` is a placeholder. The header `Content-Type` of a request
  is ignored too.

VMs created by `kiln run` and `kiln create` have the same API, at `api.sock` in their
[runtime directory](INTERFACE.md#files).

## Requests

| Request | Effect | Response |
|---|---|---|
| `GET /v1/vms` | Lists the VMs. One process has at most one | `VmList` |
| `POST /v1/vms` | Creates a VM from a `spec` or a [`snapshot`](snapshots.md#api), and starts it if `start` is true | `Vm` |
| `POST /v1/migrations` | [Receives a VM](migration.md#api) from another process | a byte stream |
| `GET /v1/vms/{vm}` | Returns the state, the spec and the process of the VM | `Vm` |
| `PATCH /v1/vms/{vm}` | [Changes a running VM](#changes-to-a-running-vm), or the [deadline](deadlines.md) of any VM | `Vm` |
| `DELETE /v1/vms/{vm}` | Kills the VM and removes it. The process exits | none |
| `POST /v1/vms/{vm}/start` | Starts a created or stopped VM | `Vm` |
| `POST /v1/vms/{vm}/shutdown` | Presses the power button. The guest may take its time, or ignore it | `Vm` |
| `POST /v1/vms/{vm}/stop` | Kills the VM without asking the guest | `Vm` |
| `POST /v1/vms/{vm}/pause` | Pauses the VM. In-flight requests of the guest complete first | `Vm` |
| `POST /v1/vms/{vm}/resume` | Resumes a paused VM | `Vm` |
| `PUT /v1/vms/{vm}/disks/{id}` | [Adds a disk](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/disks/{id}` | [Requests the guest to release](hotplug.md#removing-a-device) a disk | `Vm` |
| `POST /v1/vms/{vm}/disks/{id}/unlisted-layers` | Merges the layers of a disk [without a path](forks.md#merge-of-temporary-overlays) into a file | `LayerCounts` |
| `PUT /v1/vms/{vm}/disks/{id}/merged-layer` | Replaces the lowest layers of a disk with a [merged one](forks.md#shared-and-separate-state) | `Vm` |
| `PUT /v1/vms/{vm}/networks/{id}` | [Adds a network card](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/networks/{id}` | Requests the guest to release a network card | `Vm` |
| `PUT /v1/vms/{vm}/shares/{id}` | [Adds a shared directory](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/shares/{id}` | Requests the guest to release a shared directory | `Vm` |
| `PUT /v1/vms/{vm}/vhost-user/{id}` | [Adds a vhost-user device](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/vhost-user/{id}` | Requests the guest to release a vhost-user device | `Vm` |
| `PUT /v1/vms/{vm}/pmem/{id}` | [Adds a pmem device](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/pmem/{id}` | Requests the guest to release a pmem device | `Vm` |
| `PUT /v1/vms/{vm}/host-devices/{id}` | [Adds a PCI device of the host](hotplug.md#api) to a running VM | `Vm` |
| `DELETE /v1/vms/{vm}/host-devices/{id}` | Requests the guest to release a PCI device of the host | `Vm` |
| `POST /v1/vms/{vm}/snapshots` | Writes a [snapshot](snapshots.md#api) | `Snapshot`, or a stream |
| `POST /v1/vms/{vm}/dumps` | Writes a [crash dump](crash-dumps.md#api) | `Dump`, or a stream |
| `POST /v1/vms/{vm}/migrations` | [Migrates](migration.md#api) the VM to another process | `Vm` |
| `POST /v1/vms/{vm}/working-set` | Records the [working set](snapshots.md#working-sets) of a restored VM | `WorkingSet` |
| `POST /v1/vms/{vm}/forks` | [Forks](forks.md#api) the VM | `Forks` |
| `GET /v1/vms/{vm}/balloon` | Returns the size of the [balloon](memory.md#balloon) and the guest's memory statistics | `BalloonStatus` |
| `POST /v1/vms/{vm}/balloon/reclaim` | Reclaims the free memory of the guest | `ReclaimedMemory` |
| `GET /v1/vms/{vm}/console` | Attaches to the [console](console.md#api) | a byte stream |
| `GET /v1/vms/{vm}/debugger` | Attaches a [debugger](debugging.md#api) | the remote protocol of GDB |
| `GET /v1/vms/{vm}/vsock` | Connects to a [program in the guest](vsock.md#connections-over-the-api) | a byte stream |
| `GET /v1/vms/{vm}/events` | Follows the [events](#events) of the VM | Server-Sent Events |
| `GET /v1/metrics` | Returns the [metrics](metrics.md) | Prometheus text format |
| `GET /v1/version` | Returns the version, the features and the supported formats | `Version` |
| `GET /v1/openapi.json` | Returns the OpenAPI document | OpenAPI 3.1 |

- **A request returns when the operation has completed**, with the new state. `shutdown`, a change
  of `memory.size`, `cpu.count` or `balloon.size` and the removal of a device are the exceptions,
  because they depend on the guest.
- **All requests can be repeated**, except those that migrate a VM or create snapshots and forks. A
  repeated `DELETE` of a device fails with status 404 once the guest has released the device.
  Pausing a paused VM succeeds. Creating a VM that exists succeeds with status 200 instead of 201 if
  the request is the same, and is a conflict (`KILN-E0303`) if it differs.
- **A request body** can have at most 1 MiB, and an unknown field is an error.
- **At most 64 connections** are served at once. A further client can connect, but waits for its
  response until another connection ends. A console does not count, and has a limit of 16 clients.
  - While there are more than 40 connections, the server closes those whose client has not completed
    its request or has not accepted a response for 2 s.
  - At most 40 event streams and 16 requests that wait for a pause are served at once. A further one
    fails with status 503 and `KILN-E0104`, and can be repeated.
- **The header `traceparent`** makes a request part of an [OpenTelemetry trace](tracing.md). It is
  optional for every request.

## States

A VM is `created`, `running`, `paused` or `stopped`. A stopped VM records the reason in `stop`:
`powered-off`, `rebooted`, `crashed`, `killed`, `failed`, `migrated` or `deadline`.
[States](INTERFACE.md#states) has the state diagram, and describes what the process does after the
VM has stopped. `panicked` is true if the guest kernel has panicked and the VM still exists, for
example because the kernel halted.

## Changes to a running VM

`PATCH` takes the field names of the spec, with devices keyed by their IDs. Fields that are not in
the request stay as they are. An unknown ID is an invalid value (`KILN-E0205`):

```sh
curl --unix-socket vm.sock -X PATCH http://kiln/v1/vms/web --data-binary '{
  "memory": { "size": "4GiB" },
  "disks": { "disk0": { "rate_limit": { "bandwidth": "50MiB" } } }
}'
```

| Field | Effect |
|---|---|
| `cpu.count` | [Adds or removes vCPUs](hotplug.md#vcpus), up to `cpu.max` |
| `memory.size` | [Adds or removes memory](memory.md#memory-hotplug), up to `memory.max` |
| `balloon.size` | Sets the size of the [balloon](memory.md#balloon) |
| `disks.ID.size` | [Resizes a disk](disks.md#resize) |
| `disks.ID.rate_limit`, `pmem.ID.rate_limit`, `networks.ID.receive_rate_limit`, `networks.ID.send_rate_limit`, `serial.rate_limit` | Replaces a [rate limit](disks.md#rate-limits) |
| `rate_limits.NAME` | Replaces the limit of a group |
| `networks.ID.reach` | Changes [what the guest may reach](networks.md#updating-a-running-vm) |
| `metadata` | Replaces the [metadata](metadata.md) document |
| `lifecycle.deadline` | Extends, replaces or removes the [deadline](deadlines.md#changing-a-deadline), also if the VM is stopped |

The spec of the VM contains the new values from then on, including in snapshots. The current
size of a disk is not part of the spec, but in the field `disks` of the VM. The field `lost_writes`
contains an error for each [removed disk](hotplug.md#removing-a-device) whose overlay is incomplete.

`kiln start` starts a stopped background VM in a new process, from the spec that the `kiln` commands
have recorded. It contains the changes by `kiln update`, `kiln resize` and `kiln balloon`, except of
the memory size, but not those by other clients of the API.

## Events

```sh
curl --no-buffer --unix-socket vm.sock http://kiln/v1/vms/web/events
```

```text
id: 1798050795832
data: {"id":1798050795832,"time":"2026-12-23T18:33:15.832Z","type":"started"}
```

A client receives the newest 256 events since the VM was created, and then each new one as it
happens. If earlier events are no longer available, the first event is `missed`. The response ends
when the VM is deleted. `kiln start` begins a new list of events.

A response can also end although the VM still exists: the server closes the streams of clients that
read too slowly, and a gateway may close a connection without traffic. A client that reconnects with
the header `Last-Event-ID` receives only the events after that one, or status 404 with
[`KILN-E0302`](errors.md#kiln-e0302) if the VM was deleted and there are none. The SDKs
[do this themselves](decisions/0287-resumption-of-event-streams.md).

| `type` | Meaning | Fields |
|---|---|---|
| `created`, `started`, `paused`, `resumed` | The VM changed its state | |
| `panicked` | The guest kernel panicked. The VM continues, unless `lifecycle.on_panic` is `stop` | |
| `rebooted` | The guest rebooted, and the VM continues | |
| `shutdown-requested` | The guest was asked to shut down | |
| `deadline-passed` | The [deadline](deadlines.md) of the VM passed. If the VM was running, `paused` or `stopped` follows | |
| `stopped` | The VM stopped | `stop`, with the `reason`, a `problem` for a failure or for lost writes to an overlay, and the `exit_code` of the program of a container image |
| `memory-restored` | All memory of a restored VM is present | |
| `memory-resized` | The guest has reached the requested memory size | `size` |
| `vcpus-resized` | The guest has the requested number of vCPUs | `count` |
| `disk-added`, `disk-removed` | A disk was added, or the guest has released it | `disk`, the ID |
| `network-added`, `network-removed` | The same for a network card | `network`, the ID |
| `share-added`, `share-removed` | The same for a shared directory | `share`, the tag |
| `vhost-user-added`, `vhost-user-removed` | The same for a vhost-user device | `vhost_user`, the ID |
| `pmem-added`, `pmem-removed` | The same for a pmem device | `pmem`, the ID |
| `host-device-added`, `host-device-removed` | The same for a PCI device of the host | `host_device`, the ID |
| `snapshot-progress` | A part of a snapshot was written | `snapshot`, `written`, `size` |
| `missed` | Some events are no longer available | |

New types may be added, so ignore unknown ones.

## Errors

An error is an `application/problem+json` document (RFC 9457):

```json
{
  "type": "https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0201",
  "title": "The spec has an unknown field",
  "status": 422,
  "code": "KILN-E0201",
  "detail": "unknown field `disks[0].readonly`",
  "fix": "Use `read_only`.",
  "pointer": "/disks/0/readonly"
}
```

**Compare `code`, never the text.** A code never changes its meaning. [errors.md](errors.md)
explains each code, as does `kiln explain`. [The interface](INTERFACE.md#errors) lists the HTTP
status of each category.

## Compatibility

- **Check for features, not versions.** `GET /v1/version` lists what this process can do on this
  host in `features` ([list](INTERFACE.md#features)).
- **Within `/v1`**, fields, events and error codes are added but not removed or redefined. Ignore
  unknown fields in responses.
- [Versions and support](versions-and-support.md) defines the rules for all interfaces.

## Client libraries

| Language | Package |
|---|---|
| Go | [`sdk/go`](../sdk/go) |
| Python | [`sdk/python`](../sdk/python) |
| TypeScript | [`sdk/typescript`](../sdk/typescript) |
| Rust | [`crates/kiln-sdk`](../crates/kiln-sdk) |

They start VM processes, open the files that a snapshot or a fork needs, and offer the console and
the events as streams. Without them, any HTTP client that can connect to a Unix socket works.
Snapshots, forks and `/dev/fd/N` also need `SCM_RIGHTS`, or `kiln relay`. For access from another
host, see [remote access](remote-access.md).

If two programs launch a process with the same socket at the same time, one launch fails. A client
without an SDK can distinguish its process from another one with [`--launch-id`](INTERFACE.md#versions).

## Security

A client can do everything that the user of the VM process can: a spec names files, and Kiln opens
them. Only that user can connect to the socket. The API has no other access control
([threat model](threat-model.md#api-access)).
