# 0253: Host resources of a spec

**Context.** The destination of a migration receives the spec of the VM twice: in the outline, with
which it checks its host before the transfer, and in the final state, from which it creates the VM
([0175](0175-live-migration-by-precopy.md)). It compared only the memory layouts of the two. If
they named different files, the destination used files that it had not checked.

The two specs can legitimately differ. During the transfer, clients can change rate limits, network
policies, the metadata, the deadline, and the sizes of the balloon, the memory and the vCPUs. The
guest can release a removable device, which the source then removes at the pause. A client cannot add
a device during a migration.

**Choice.**

1. **`VmSpec::host_resources` returns the resources of the host that a VM needs:** the maximum
   number of vCPUs and size of the memory, the reserved huge pages, and all resources with a name,
   such as files, sockets, tap devices, ports and PCI devices. Each of the latter has a kind and an
   access: `read`, `write` or `create`.
2. **The destination requires that the resources in the outline cover those in the final state,**
   with the overrides applied to both. The resources of each device must be the same, but a device
   can be missing. Kiln finds the devices by their IDs, because their positions change. Otherwise,
   the migration fails, and the guest continues on the source.
3. **The JSON Schema marks the same fields** with the key `x-kiln-host-resource`. Its value lists
   the possible kinds and accesses, because they can depend on other fields: a disk with an overlay
   only reads its image. Quantities have only a kind.
4. **One function lists the paths of a spec,** with the use of each. The resolution of relative
   paths, the file descriptors and the host resources all use this list.

A test compares the marks with the resources of specs that together use every field in every way.
Another test lists the text fields without a mark, so a new path cannot be forgotten.

**Limits.**

- The resources do not contain what every VM needs, such as `/dev/kvm`, or the CPU features of the
  guest. The outline describes the processor separately.
- The options of a restore, such as the socket of a memory server, are not part of a spec.

**Rejected.**

- *A comparison of the whole specs.* It would refuse migrations during which a setting changes.
- *The checks again with the final state.* The guest is paused at this point. The checks also do not
  cover all resources: Kiln would only notice a different console log by creating it.
- *The spec of the outline for the VM.* It would lose the changes during the transfer.
