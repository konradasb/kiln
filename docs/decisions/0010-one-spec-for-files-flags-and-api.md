# 0010: A single spec for files, flags and the API

**Context.** Firecracker's API configures a VM with one call per component, in an order that the
client must know. Its configuration file uses different names for the same things. Cloud Hypervisor
accepts a single document, but its flags have their own syntax and names. A program that
supports both needs separate code for each.

**Choice.** `docs/INTERFACE.md`. The least obvious decisions:

- **`kiln serve` offers `/v1/vms` for a single VM.** Each process has one VM, but a client should
  create VMs in the same way on every server. A path that names the VM satisfies both. Listing VMs
  needs no daemon, because the runtime directory serves that purpose.
- **Verbs are separate requests** (`POST …/pause`), not a `PATCH` of the state. `stop` has options,
  and a desired state would not specify who waits.
- **Quantities are strings with units**, including in JSON. This costs a client one conversion,
  which the SDKs perform. It rules out a mistake that Firecracker (MiB) and Cloud Hypervisor (bytes)
  users make when they switch.
- **Restore is create.** A snapshot, a migration and a spec are three sources of a new VM. A VM
  therefore never exists in a state where it must not be touched until something is loaded into it.
- **Disk formats are never auto-detected**, for the reason given in the interface document.
- **Performance counters are hidden by default.** See decision 0006: a guest that sees them can
  spend 17 ms of its boot waiting for them.

**Cost.** No setting can be spelled in two ways, so users coming from Firecracker or Cloud
Hypervisor must translate their configuration. The SDKs keep that effort small. There are no front
ends that do the translation for them (decision 0013).
