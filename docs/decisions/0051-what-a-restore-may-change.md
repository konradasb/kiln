# 0051: Overrides on restore

**Context.** A snapshot contains the spec of its VM, including the paths, tap devices and sockets of
the host on which it was saved. A restore may need different ones: for a second VM from the same
snapshot, for another host, or for a copy of a disk. A guest has already probed its hardware and
does not expect it to change.

**Choice.** (Decision [0060](0060-what-is-new-in-a-child.md) adds the CID to what can change.)

- **The restore request takes `overrides`, which have their own types** (`SpecOverrides`). Their
  fields are named as in the spec, but include only those that are invisible to the guest. A field
  such as `memory.size` or `mac` is unknown there and is rejected like any other unknown field. No
  run-time check of what is allowed is needed.
- **Devices are identified by ID**, not by position. An ID that the VM does not have is an error that
  lists the IDs it does have.
- **Guest-visible device properties are compared.** A snapshot holds the registers of each device. A
  disk with a different length, or a tap device with a different MTU, is rejected with an error
  naming the device ID. It is not handed to a guest that expects otherwise.
- **`serial.output` is not inherited.** The path and size of the previous output destination do not
  apply to a different one.
- **`lifecycle.on_stop` is `stay` unless the request says otherwise.** The saved VM's value applied
  to the process in which that VM ran.
- **`kiln snapshot restore` relocates what was in the saved VM's runtime directory.** A vsock socket
  path chosen by Kiln moves to the new VM's directory. The console log of the restored VM is limited
  to 4 MiB, like that of every background VM, because the runtime directory is held in memory.

**Rejected.**

- *A complete spec, compared with the saved one.* Every caller would have to repeat the values they
  do not want to change, and would learn only from an error which ones can be changed.
- *A patch of arbitrary fields.* It is untyped, so mistakes are found late or never.
- *Paths relative to the snapshot.* They help only if the disks are in the snapshot directory.

**Known limits.**

- Disk contents are not checked for changes since the snapshot. That would require reading the whole
  disk.
- Guest memory size and vCPU count cannot be changed on restore. Resizing a running VM is a separate
  feature.
