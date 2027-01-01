# 0279: Records of interrupted commands

**Context.** The commands of `kiln` change a VM in two steps: a request to the process of the VM, and
a new `vm.json` ([0221](0221-records-of-background-vms.md)). A command can be killed between them, for
example by `SIGKILL`, the OOM killer or the end of a session. The record then differs from the VM:

- **VMs without a record.** `kiln create`, `run --detach`, `snapshot restore` and `fork` wrote
  `vm.json` after the process had created the VM. After a kill in between, the VM ran, but `kiln ps`
  did not list it, and `kiln rm` did not find it.
- **Overlays of a fork.** A fork freezes the overlay of the forked VM, which continues with a new one.
  After a kill before the new record, `vm.json` named the frozen overlay. The next `kiln start` after
  the end of the VM failed, and no command knew the overlay with the newest data.
- **Migrations.** After a kill between the handover and the record, `kiln start` could start a second
  copy of a guest that runs on the destination.

The second case lost no data silently. The header of each overlay contains its state, its random ID
and the ID of the content below it. A fork writes the header of the new overlay first, then marks the
old one as frozen, and only then does the guest write to the new one. Kiln refuses to write to a
frozen overlay, so a VM never starts without the newest writes.

**Choice.** What a command intends is on the disk before its request, or the process of the VM
records the result itself. The next command completes the work of a killed one.

## New VMs

The process of `kiln create`, `run --detach`, `start` and `snapshot restore` writes `vm.json` itself,
before the guest runs, as that of `kiln serve --detach` already does
([0176](0176-background-process-without-a-vm.md)). Until then, the process ends with its command. The
command only adds what the process cannot know.

| Kill of the command | State |
|---|---|
| before the record | The process ends too. The directory has no `vm.json`, and the next command removes or reuses it. `kiln rm NAME` removes the files of a VM from an image |
| after the record, while the process still depends on the command | The process ends too. The VM is listed as stopped, and `kiln rm` removes it |
| afterwards | The VM is listed and runs |

The record comes from the process before the guest runs, so a guest cannot have compromised it.

## Forks

Before its request, `kiln fork` writes the file `vm.json.fork`:

- for the forked VM, with the paths of the new overlays, beside its record;
- for each child, with the complete description of the child and the overlays of the forked VM, in the
  directory of the child.

It removes each file after the record of the same VM. The next command that changes the forked VM,
and each command that looks for VMs, completes a fork whose command no longer exists:

- **The overlays of a running VM** are those that its process reports. From this report, Kiln uses
  only the choice between the paths that `kiln fork` has written, because the guest may have
  compromised the process.
- **The overlays of a stopped VM** follow from the headers: the new overlay is in use if the old one
  is frozen and the new one is on top of it.
- **A child** is listed if a process holds its lock, or if one of its overlays has content.
  Otherwise, it never existed, and its files are removed.

| Kill of `kiln fork` | State |
|---|---|
| before the files of the children | The VM is unchanged, and its next change removes the new overlays |
| before the request | Also the files of the children are removed |
| after the request, before the switch to the new overlays | The process may still execute the request. Unused overlays remain until the process has ended or has answered |
| during the switch | The VM continues, and reports its overlays. If it ends, the headers show the overlay with the newest data |
| after the switch, before the records | All children are listed. The record of the VM receives the new overlays |
| between two records | The remaining ones are completed. A completed record does not change again |
| before the removal of the files | The files agree with the records, and are removed |

An unused overlay is removed only if no process can use it any more: after the end of the process, or
if the overlay is empty and the request has been answered.

An earlier version of Kiln treats the file as a temporary one. The process of the VM can have an
earlier version too, because the API does not change.

## Migrations

`kiln migrate` writes the file `vm.json.migration` with the destination before its request, and waits
until the file is on the disk. It locks the file for its lifetime. If the command is killed during
the copy, the process cancels the migration, as after Ctrl-C. During the handover, the migration
continues, or its outcome becomes unknown because the command has held the connection to the
destination. The next change of the VM settles this:

| Answer of the process | Result |
|---|---|
| The VM has migrated | The migration is recorded |
| The guest runs, or has stopped for another reason | The guest belongs to this host, and the file is removed |
| The guest is paused, or there is no answer | The outcome is unknown, and the file remains |

`kiln start` refuses a stopped VM with this file, and names the destination. This also applies while
the command still waits for the outcome, because the process of the VM can end before. After a check
of the destination, the user removes the VM with `kiln rm`, or deletes the file and starts the VM.
`kiln resume` also removes the file, because the user has decided that the guest continues here.

If the file cannot be written, the migration continues with a warning. A full disk is a reason to
migrate a VM.

## Merges of disk layers

After a kill of `kiln disk merge --vm` between the request and the record, `vm.json` named the
original layers. The user can remove these, because the VM uses the merged one. The VM could then not
start again. The command therefore writes the file `vm.json.merge` before its request, with the disk,
its recorded layers and the path of the merged one. It removes the file after the record. The next
command that changes the VM settles an interrupted merge:

| Answer of the process | Result |
|---|---|
| The lowest layer of the disk is the merged one | The merged layer is recorded, and the file is removed |
| Any other layer | The record keeps the original layers. The file remains until the end of the process, which may still have the request |
| The process has ended | The record keeps the original layers if all exist, and otherwise receives the merged one. The file is removed |
| No answer | The record and the file remain |

The guest may have compromised the process, so no path in its answer is recorded. Without the process,
only the presence of the files decides. Both alternatives have the same content, except for a
temporary overlay that was merged too. Its content is lost with the end of the process, as without a
merge, unless the original layers are gone.

An unused merged layer is not removed. Its content is complete, and the user has chosen its path.

## Other changes

| Change | Order | After a kill in between |
|---|---|---|
| `device add` | record, then request (before: the reverse) | While the process runs, its report corrects the record. If it has ended, the next start adds the device. In the earlier order, the next start lacked a device that the guest had used |
| `device rm` | request, then record | While the process runs, its report corrects the record. If it has ended, the next start has the device again. No data is lost |
| `update`, `resize`, `balloon` | record, then request (before: the reverse) | The next start uses the requested values |
| growth of a disk | the size is that of the file | nothing to record |
| `rm` | record, name, files | The rest is removed by the next `kiln rm` or `kiln ps` |

If the process refuses a request, the command restores the earlier record.

**Tests.** In the unit tests, a command kills itself at each of these points, and a simulated VM
answers the requests. Outside of tests, the points have no effect. The tests with real guests perform
the steps of a command before the kill themselves, or restore the files that it would have left. No
test depends on the time of a kill.

**Rejected.**

- *A pipe between the command and a forked child*, which ends the child if the command is killed
  before its record ([0270](0270-ownership-of-processes-and-sockets-in-the-sdks.md)). It needs a new
  field of the API and a new version of the process, and does not answer which overlay the forked VM
  uses.
- *The process of the forked VM writes the records.* Its guest may have compromised it, and the
  records decide which files the commands open and delete.
- *An entry for each step in a journal.* The state of the process and the headers already show which
  steps have happened.
- *A merged layer that the headers of the overlay and the layer confirm.* The process can write its
  overlay, and would then select the layer. Read-only disks and temporary overlays have no such
  header.
- *A search for processes without a record.* A process ID does not prove which VM it has.

**Known limits.**

- A kill between the creation of an overlay file and `vm.json.fork` leaves an empty file.
- The directory of a child is in memory. If the host restarts before the next command, a child of a
  killed `kiln fork` is not listed. Its overlay remains, and contains its data.
- A power failure after a kill can lose the headers of the overlays, or the files that this decision
  adds for forks. `kiln start` then refuses the frozen overlay, as before.
- A fork into many children needs several requests, and pauses the VM meanwhile. A kill leaves the VM
  paused. `kiln ps` shows this, and `kiln resume` continues the guest.
- A child that has ended, and that had no persistent overlay with content, is removed and not listed.
- The records do not contain forks by other clients of the API of a background VM. The recorded
  overlay is then frozen, and only the process knows the path of its successor. `kiln fork` refuses
  such a VM before its request, because the records of the VM and its children would lack a layer. A
  comparison of the recorded paths with those of the process would need another request, and would
  refuse two names of the same file.
