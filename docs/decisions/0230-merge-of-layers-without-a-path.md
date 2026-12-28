# 0230: Merge of layers without a path

**Context.** `kiln disk merge --vm` replaces the layers of a running VM with one merged layer
([decision 0166](0166-merged-layers-for-a-running-vm.md)). The client performs the merge, so it
needs the paths of the layers. After a fork, a
[temporary overlay](0065-overlays-that-go-away-with-their-vm.md) becomes a layer without a path. A
disk can have 16 layers, so a VM with a temporary overlay could be forked at most 16 times with
writes in between.

The files alone are not sufficient for a merge. The map of a temporary overlay, which records the
written sectors, exists only in the memory of the parent and its children. The map in the file stays
empty.

**Choice.** The VM process writes the content of these layers to a file of the client, with
`POST /v1/vms/{vm}/disks/{id}/unlisted-layers`. An unlisted layer is one that the `layers` in the
spec do not contain: a former temporary overlay, or a layer from the snapshot below a temporary
overlay. The file then contains one layer with a complete map and the content ID of the highest
layer.

1. The client creates an empty file, and sends its open descriptor.
2. The VM pauses the guest, takes references to the maps and the files of the layers, and resumes
   the guest.
3. The loader thread, which also writes snapshots, merges the layers into the file.
4. If the spec contains layers, the client merges them with this file into another one.
5. The client sends the result with `PUT …/merged-layer`, as before. The number of replaced layers
   now also counts the unlisted ones, and the VM still verifies the content by ID.

- **No descriptor leaves the VM process.** The client receives only the content of the unlisted
  layers. A full snapshot contains the same data, so the client gets no additional access.
- **The VM does not merge the layers in the spec.** The client reads them with its own permissions,
  because it may lack access to files that the VM process has open.
- **The VM needs no additional system call.** The loader thread already copies disks for snapshots.
- **Forks and snapshots are refused during the merge,** because they need the loader thread at rest.
- **A reboot of the guest or a stop of the VM ends the merge,** because the loader thread loads the
  boot files. The VM keeps its original layers. The merge also ends if the client disconnects.
- **The spec contains the merged layer.** Children and snapshots refer to it by its path, like any
  other layer. A new start of the VM begins with its content, which is no longer temporary.

**Rejected.**

- *Read-only descriptors of the layers for the client.* The client would also need the maps. A
  process of the same user can open such a descriptor again for writing through `/proc/self/fd`,
  and could then change a layer that other VMs use. The descriptors would also share their status
  flags and locks with all VMs of the family.
- *A map in the file of each frozen temporary overlay.* Every fork would have to write the map,
  although few VMs need a merge.
- *A child process for the merge,* like the one that makes a frozen overlay durable. It would share
  the guest memory, so the guest would copy each page that it writes during the merge.

**Evidence.** Unit tests merge layers whose maps are only in memory, and replace 16 former temporary
overlays of a simulated guest. Tests with Linux guests, which need KVM, cover a VM with a temporary
overlay that is forked 16 times, refused the next fork, and forked again after the merge.

**Known limits.**

- If the spec contains layers, the unlisted data is written twice, and temporarily needs twice the
  space. The first copy is in the file `<output>.unlisted`, which remains if the command is killed.
- The command cannot know in advance whether a disk with a temporary overlay has layers. With
  several such disks, it requires `--disk`.
