# kiln-spec

VM spec: the single document that describes a VM.

**Runs in** the VMM process, the command line and the Rust SDK · **No `unsafe`** · **No I/O**

## The problem

A VM has many settings: CPUs, memory, disks, network cards and more. Users set them in different
ways: in a file, with command-line options, through the API, or through a snapshot. If each way has
its own names and rules, users must learn all of them, and a setting is easily lost in a conversion.

Kiln has one format for all of these. The types in this crate are the only definition of the format.
The JSON Schema, the OpenAPI document and the models of the Python and TypeScript SDKs are generated
from them.

A misspelt setting must not go unnoticed. For example, a disk with `readonly` instead of `read_only`
would be writable if Kiln ignored unknown fields. Kiln therefore rejects them, and suggests the
correct name:

```text
unknown field `disks[0].readonly`
fix: use `read_only`
```

## Background

**TOML and JSON.** Both are text formats for structured data. TOML is more suitable for files that
people write, and JSON for programs. A Kiln spec has the same fields in both:

```toml
boot.kernel = "vmlinux"
memory.size = "1GiB"
cpu.count = 2

[[disks]]
path = "rootfs.ext4"
```

**JSON Schema.** A schema describes the fields and types of a JSON document. Editors use it for
completion and error checks.

**JSON Pointer.** This standard (RFC 6901) defines a notation for a location in a JSON document,
such as `/disks/0/readonly`. Programs can use it to highlight the invalid field.

## How it works

```mermaid
flowchart LR
    file["TOML or JSON file"] --> parse
    options["command-line options"] --> parse
    request["API request"] --> parse
    parse["parse:<br>unknown fields,<br>invalid values"] --> spec["VmSpec"]
    snapshot["spec in a snapshot"] --> override["apply overrides"]
    override --> spec
    spec --> validate["validate:<br>relations between fields"]
    validate --> vmm["VMM"]
```

**Two stages.** Parsing detects errors in individual fields. Validation detects errors that involve
several fields, such as a balloon that is larger than the memory. The stages are separate because a
file can be incomplete: the kernel can come from a command-line option.

**Errors.** Each error contains an error code, the location of the field, the cause and, if
possible, a fix. The JSON library of Rust reports errors only as text, without the location of the
field. This crate therefore has its own deserializer, which converts parsed JSON or TOML into the
types and tracks the location. The parsed JSON borrows its strings from the text, which saves most
allocations of a request ([decision
0207](../../docs/decisions/0207-less-work-before-the-create-response.md)). Suggestions for unknown fields use a measure of string similarity.

**One deserializer.** The compiler generates the parsing code of each type separately for each
deserializer. All documents with a spec therefore use the deserializer of this crate. Together with
a similar change for the machine state, this reduced the size of the `kiln` program from 7.27 MB to
6.84 MB.

**Overrides.** A restored VM continues with the devices that the guest has already configured. A
restore can replace host resources, such as the path of a disk or the name of a tap device, but not
settings that are visible to the guest, such as the number of CPUs. `SpecOverrides` contains only
the permitted settings, so a request with any other setting fails with "unknown field". The CID of
the vsock device is an exception: the device announces a change to the guest.

**File descriptors.** A path of the form `/dev/fd/5` refers to an open file that the client passes
with the request. The process of the VM then needs no permission to open the file. The numbers are
not valid after the request, so a restore must replace them.

**Host resources.** `VmSpec::host_resources` returns what a VM needs from its host: vCPUs, memory,
reserved huge pages, files, sockets, tap devices, ports and PCI devices. Each resource with a name
has a kind and an access. The destination of a migration uses this list to detect a source that
announces one VM and sends another. The JSON Schema marks the same fields with the key
`x-kiln-host-resource`, and a test compares the two.

## How it fails

- **Invalid syntax:** the error contains the line and the column.
- **Unknown field, missing field or invalid value:** the error contains the location of the field.
- **Too many entries, or too large a document:** a spec has at most 256 devices of one kind and
  64 KiB of metadata, and the spec in a saved state has at most 16 MiB of text. Parsing ends at the
  limit, so the size of the file bounds the memory use.
- **Relative path in an API request:** the request fails, because the VM process does not know the
  working directory of the client.
- **Response of a newer Kiln version:** clients ignore unknown fields in responses, so older clients
  continue to work.

Property tests generate arbitrary documents, and check that parsing never panics and that each error
contains an existing location.

## Comparison

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Formats | TOML, JSON, options | JSON | JSON, options |
| API | one document | one request per component | one document |
| Configuration file | the same document | one JSON file with the requests of all components | none |
| Unknown fields in requests | rejected, with a suggestion | rejected | ignored |
| Error for an invalid field | error code, JSON Pointer and fix | message of the JSON library | message of the JSON library |
| Changes in a restore | host resources of all devices | paths of disks, pmem devices and vsock, and tap device names | file descriptors, consoles and memory zones |

## Code map

| File | Contents |
|---|---|
| [`src/vm.rs`](src/vm.rs) | `VmSpec`, the complete document |
| `src/boot.rs`, `src/cpu.rs`, `src/memory.rs`, `src/balloon.rs`, `src/devices.rs`, `src/share.rs`, `src/rate_limit.rs`, `src/metadata.rs`, `src/published_port.rs` | the parts of the document |
| `src/pmem.rs`, `src/vhost_user.rs`, `src/host_device.rs`, `src/device_kind.rs` | devices other than disks and network cards, and the kinds of devices that have an ID |
| `src/disk_format.rs`, `src/disk_server.rs`, `src/layer_server.rs`, `src/direct_io.rs` | images that are not raw, disk servers, and disks without the page cache |
| `src/deadline.rs`, `src/panic_files.rs` | the deadline of a VM, and the files that Kiln writes at a panic |
| [`src/validation.rs`](src/validation.rs) | checks of the complete document |
| [`src/entry_limits.rs`](src/entry_limits.rs), [`src/metadata/limited_document.rs`](src/metadata/limited_document.rs), [`src/saved_spec.rs`](src/saved_spec.rs) | limits that apply during the parsing |
| [`src/reader.rs`](src/reader.rs), [`src/reader/tree.rs`](src/reader/tree.rs), [`src/error.rs`](src/error.rs) | the deserializer, the parsed JSON and the errors |
| [`src/overrides.rs`](src/overrides.rs), [`src/overrides/devices.rs`](src/overrides/devices.rs) | changes to the spec in a restore |
| `src/saved_memory.rs`, `src/saved_clock.rs` | options of a restore |
| [`src/descriptors.rs`](src/descriptors.rs), `src/paths.rs` | file descriptors and paths |
| [`src/host_resources.rs`](src/host_resources.rs) | the resources of the host that a VM needs |
| `src/schema.rs` | the JSON Schema |

[The interface](../../docs/INTERFACE.md) documents all fields.

## Tests

```bash
cargo test -p kiln-spec
cargo xtask fuzz spec
```

A test compares the schema in `docs/vm.schema.json` with the types. The fuzz target passes arbitrary
input to the parser.

## Decisions

- [0010](../../docs/decisions/0010-one-spec-for-files-flags-and-api.md): a single spec for files,
  flags and the API
- [0019](../../docs/decisions/0019-reading-the-spec.md): parsing and validation
- [0045](../../docs/decisions/0045-a-small-program.md): one deserializer per type
- [0051](../../docs/decisions/0051-what-a-restore-may-change.md): permitted changes in a restore
- [0093](../../docs/decisions/0093-file-descriptors-in-place-of-paths.md): file descriptors in place
  of paths
- [0231](../../docs/decisions/0231-snapshots-with-disks-as-open-files.md): files in passed
  directories
- [0253](../../docs/decisions/0253-host-resources-of-a-spec.md): host resources of a spec
