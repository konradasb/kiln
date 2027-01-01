# 0221: Records of background VMs on the disk

**Context.** The directory of a background VM is in the runtime directory of its user
([0027](0027-vms-in-the-background.md)), which is in memory. After a restart of the host, the
overlay of a VM from a container image was still on the disk ([0200](0200-oci-images.md)), but
`kiln ps` did not list the VM, and `kiln start` could not start it. Docker lists such a container as
stopped, and starts it again with its data and options.

Firecracker 1.19 and Cloud Hypervisor 55.0 have no list of VMs, so their users need a program that
stores the configuration of each VM.

**Choice.** Each background VM has a record on the disk, `vm.json` in the directory `vms/NAME` of
the image store. The first command that looks for VMs after a restart creates the missing
directories in the runtime directory again. They are then like those of VMs whose process was
killed, so all commands work without a special case.

- **The place is that of the files of VMs from images.** Everything that remains of a VM is in one
  directory, and `kiln rm` removes it. Root and other users already have separate stores. VMs
  without an image have a record too.
- **The record contains the spec, the runtime directory and the identity of the process.** The state
  of the VM is not in it: after a restart, every VM is stopped. The console log is lost.
- **Only the user can read it** (mode 0600 in a directory with mode 0700). A spec can contain
  secrets in the metadata and in the kernel arguments.
- **After the start of the guest, only the commands of the user write it, not the process of the VM**,
  which the guest may have compromised. The process writes the first record itself, before the guest
  runs, so that a kill of the command leaves no VM without a record
  ([0279](0279-records-of-interrupted-commands.md)).
- **A change of the VM replaces the record atomically**, for example after a fork, which makes the
  overlay a layer. If this fails, the command fails. A failure for a new VM is only a warning,
  because the VM can run without a record.
- **The record of a migrated VM has a marker**, `has_migrated`, with which `kiln start` refuses the
  VM. `kiln migrate` waits until the marker is on the disk before it removes the VM. Otherwise, a
  second copy of the guest could start after a crash of the source host.
- **The lock of the runtime directory also protects the record.** `kiln rm` removes the record while
  it holds the lock, and a command that creates the directory again reads the record after it has
  acquired the lock. A removed VM therefore cannot return.
- **A VM belongs to one runtime directory.** Root has `/run/user/0/kiln` in a login session, and
  `/run/kiln` in a service. A VM in one of them is not visible in the other, before and after a
  restart. A record is never replaced by that of a VM in another runtime directory.
- **A VM belongs to one host.** Several hosts can share a home directory, and the runtime directory of
  a user has the same path on each of them. The record contains a hash of `/etc/machine-id`, so a
  host neither lists nor starts the VMs of another one. A second VM with the same name on another
  host has no record, and does not exist after a restart.
- **The runtime directory names the image store.** Each directory contains a file `store` with the
  path of the store that has the record and the data of the VM. A command with another value of
  `KILN_IMAGES` could otherwise not find the record: `kiln rm` left it behind, and the VM existed
  again as stopped. The children of a fork belong to the store of their parent, which contains their
  overlays. The file must belong to the current user and contain an absolute path.
- **A process that still runs is detected.** `systemd` also removes the runtime directory when the
  user has logged out, and the processes can continue. The process ID, the start time and the ID of
  the boot identify the process. Kiln then does not start the VM a second time, and names the
  process.
- **A record that Kiln cannot read is an error and stays unchanged.** `kiln ps` prints a warning and
  lists the other VMs. An unknown field is an error too: an older version of Kiln could otherwise
  start the VM without a protection that it does not know. `kiln rm NAME` removes the VM.
- **Data that such a VM may need is not removed.** Its spec is unknown, so it can be the child of a
  fork that needs the overlay of another VM, or use any image.

A VM that `kiln run` runs in the foreground has no record, because it ends with its command.

**Rejected.**

- *The whole state on the disk instead of the runtime directory.* Sockets and locks have no meaning
  after a restart, and the logs of all guests would write to the disk.
- *Reading the record without creating the directory again.* Each command would need a second way to
  find, lock and start a VM.
- *A start of the VMs with the host.* Kiln has no daemon. A service of `systemd` with `kiln serve`
  or `kiln jail` starts with the host ([operation](../operations.md#systemd)).
- *A lock on the record for the lifetime of the VM process.* It would also detect a process that
  still runs. Each process, including the children of a fork, would need one more descriptor.

**Known limits.**

- Kiln does not wait for the disk after it has written a new record, because a fork into many VMs
  would multiply this wait. If the host loses power within seconds after the creation of a VM, the
  record can be missing or empty. A replaced record is durable. The same applies to the initramfs
  of a new VM from a container image, without which the VM cannot start again.
- VMs from earlier versions of Kiln have no record until `kiln start` creates their process again.
- After a restart, the stop reason of every VM is `failed`, even if its guest had shut down before.
  Only the reason `migrated` remains.
- A file that was passed as a descriptor (`/dev/fd/N`) no longer exists, so `kiln start` fails.
- The records are in the directory that `KILN_IMAGES` selects. Commands with another value do not
  find them after a restart.
- A VM of Kiln 1.0 does not name its store until `kiln start` creates its process again.
