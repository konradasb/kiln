# 0013: No drop-in compatibility with Firecracker or Cloud Hypervisor

**Context.** The first design of Kiln served the APIs of both projects, so that existing clients
could run on it unchanged. That requires:

- using Firecracker's and Cloud Hypervisor's names and reporting their versions;
- an unversioned page-fault handshake;
- a snapshot directory that a client edits;
- an error that clients identify by its message text;
- MMIO, because guests boot with `pci=off`.

Each of these would have had to be built, tested and maintained indefinitely, and none is good
design.

**Choice.** Kiln has a single interface, its own, and reports only its own version. What a platform
for sandboxes *does* with a VMM remains the yardstick. Each need is met by a capability that
improves on those of the other two:

| Need | Capability |
|---|---|
| Memory from object storage on resume | A documented, versioned memory server protocol, and a Go library for writing servers |
| Restore onto a different tap, disk or socket | Typed `overrides` in the restore request. Nobody edits a snapshot |
| Snapshots of changes only | Incremental snapshots with holes for unchanged pages, in a documented chain |
| Knowing when a snapshot can be taken | Typed states and stable error codes; an incremental snapshot can be taken at any time |
| A jail that the caller populates | `kiln jail` accepts a prepared root, and becomes the VMM in the same process |
| Consoles, NBD disks, exit on power-off | Spec settings |
| Discovering what a VMM supports | `kiln version --output json` and `GET /v1/version` list features |

`docs/INTERFACE.md` defines their form.

**Proof.** Two tests of the Go SDK run the operations of such a platform with real guests:
`TestAPlatformMovesAndForksCheckpoints` and `TestAResizedVMIsRestoredOnAnotherTap`.

**What this supersedes.** This decision supersedes the compatibility front ends in the architecture
and decision 0010. The MMIO transport must now be justified by benchmark results alone.

**What stays.** The benchmarks still drive Firecracker and Cloud Hypervisor through their APIs,
because that is measurement. Features that they have and Kiln needs, such as rate limits, a metadata
service and CPU templates, also stay, in Kiln's own form.

**Cost.** Nobody can try Kiln by swapping a binary. Clients must be modified to use it, so the SDKs
must keep that change small.
