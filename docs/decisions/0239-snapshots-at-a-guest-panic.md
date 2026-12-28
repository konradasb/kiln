# 0239: Snapshots at a guest panic

**Context.** With `lifecycle.panic_dump`, Kiln writes a crash dump when the guest kernel panics
([0188](0188-crash-dumps.md)). The dump contains the memory and the registers. It lacks the disks
and the state of the devices, and no VM can continue from it. A client can take a snapshot after the
event `panicked` ([0142](0142-immediate-panic-reports.md)), but a guest that resets its machine
directly after the report is gone by then.

**Choice.** `lifecycle.panic_snapshot` is a directory for a snapshot at the panic.

- **A path beside `panic_dump`, and no new value of `on_panic`.** The snapshot needs a path, and
  `on_panic` still decides whether the VM stops afterwards.
- **The reaction to a panic is the same as for a crash dump.** The VM is paused from the report to
  the end of the snapshot. A reset, a power-off or a triple fault takes effect afterwards. The
  memory copy of a client's snapshot is cancelled, and its disk copy is completed first.
- **Kiln creates and opens the files with the VM,** because a confined process cannot open files. It
  closes the directory before the guest runs, so a compromised process reaches no other file in it.
  The directory can be a passed descriptor.
- **The first snapshot is kept.** A restored VM maps the memory file, and a change would corrupt its
  guest. Kiln closes the files after a complete snapshot, and does not open them again if the
  directory already contains one. A new start of the VM therefore succeeds, with a warning in the
  log.
- **An incomplete snapshot is no snapshot.** The state file is written last. After an error, such as
  a full disk, all files are emptied, and the next panic is saved.
- **All disks with an overlay are included,** also persistent ones. The original VM can then start
  again while the snapshot is examined.
- **The snapshot is always complete,** and is not a parent for the change tracking. Clients do not
  know its ID.
- **The snapshot does not contain the path itself.** A restore on another host would otherwise
  require this directory.
- **Children of a fork have no directory,** because two VMs cannot write to the same files.
- **A VM has a snapshot or a crash dump, but not both.** `kiln dump` writes a dump of the restored
  VM.
- **Devices with state outside the process are refused with the spec,** because each snapshot would
  fail.

**Rejected.**

- *A new directory for each panic.* The process would need access to the parent directory, and a
  guest that panics in a loop would fill the disk.
- *The last panic instead of the first,* as for a crash dump. A dump is only read, but the files of
  a snapshot can be in use.
- *An incremental snapshot.* It would depend on a parent that the client may have deleted.

**Consequences.**

- The guest is paused while its disks are copied, unlike during a snapshot of a client.
- A disk with a temporary overlay that is added to the running VM has no file. The snapshot then
  fails, and the log contains the reason.
- A guest without a driver for pvpanic has no snapshot at a panic.
