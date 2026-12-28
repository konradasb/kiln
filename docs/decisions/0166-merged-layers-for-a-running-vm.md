# 0166: Merged layers for a running VM

**Context.** Each fork of a VM adds a layer to its disks if the guest has written data since the
previous fork. A disk can have 16 layers ([decision 0063](0063-disks-that-fork-with-their-vm.md)),
so a long-running parent of many forks reached this limit. `kiln disk merge` combined the layers
into one file, but the VM had to be restarted to use it.

**Choice.** The client merges the layers while the guest runs, and then passes the merged file to
the VM process with `PUT /v1/vms/{vm}/disks/{id}/merged-layer`. The VM replaces the lowest layers of
the disk with this file. `kiln disk merge --vm NAME` performs both steps.

- **The merge needs no pause.** Layers never change. The guest is paused only for the replacement,
  which creates new io_uring instances for the disk, as a fork does.
- **The VM process does not merge.** It is confined, and can neither create files nor start a thread
  for the copy.
- **The request contains the number of replaced layers,** counted from the lowest one. A fork during
  the merge adds a layer above them, so the number remains correct.
- **The VM verifies the content by ID.** A merged layer has the ID of the highest layer that it
  contains. The VM refuses a file with another ID, with another base, or without a read-only
  descriptor, and continues with its original layers.
- **The overlay stays unchanged.** It records only the ID of the content below it. Chains of
  incremental snapshots also remain valid.
- **The overlay stays locked.** Old and new state of the disk share one open file and its lock
  during the replacement, so no other process can open the overlay for writing.
- **Only forkable VMs accept the request.** The seccomp filter of other VMs does not allow new
  io_uring instances. Such VMs do not receive additional layers either.
- **Kiln does not remove the original layers.** Children and snapshots can refer to them.

**Measured** on the lab host (Intel Pentium J5040, Linux 6.12) with a release build, files on a
tmpfs and a guest that writes continuously with direct I/O, for a layer with 250 MiB of data
(medians of 50 runs with 95% intervals):

| Step | Duration |
|---|---:|
| Merge, while the guest runs | 174 ms (173 to 176) |
| Request with the replacement | 0.67 ms (0.66 to 0.69) |

**Rejected.**

- *The merged file as part of the next fork request.* A VM can then no longer be forked once it has
  16 layers, although this is the usual moment for a merge.
- *An automatic merge by `kiln fork`.* The merge takes as long as a copy of the data, and requires
  free space for it. The user decides when to spend both.
- *Replacement of layers in the middle.* The merged file would also have to match the layer below
  it. A merge of the lowest layers is sufficient to stay below the limit.

**Evidence.** A Linux guest writes to its disk before, during and after a merge, is forked 16 times,
refused the next fork, and forked again after the merge. After a restart it finds its last write.
Another guest in a confined thread continues with its layers after requests with a wrong file,
number or disk, and its child still reads the original layers.

**Known limits.**

- A layer from a temporary overlay has no path, so the client cannot merge it. [Decision
  0230](0230-merge-of-layers-without-a-path.md) removes this limit.
- The merged layer needs as much storage as the data in the original layers, in addition to them.
