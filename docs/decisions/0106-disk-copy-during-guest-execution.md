# 0106: Disk copy during guest execution

**Context.** A snapshot includes what the guest wrote to its disks
([0066](0066-disks-in-snapshots.md)). The VM was paused until all files were on storage. For a guest
that had written 100 MiB, this took 0.7 to 0.8 s on the SATA disk of the lab host.

**Choice.**

- **The VM resumes as soon as its memory is copied** to the page cache of the host. The disks are
  copied while the guest runs, and all files are written to storage afterwards.
- **The copy is made before writes** (copy-before-write). The thread that writes the snapshot and
  the device share the set of uncopied sectors. If a guest write overlaps the set, the device holds
  the request, and the copy continues with these sectors. Reads and all other writes do not wait.
- **A step copies at most 1 MiB**, so a held write waits for few steps. All disks of the snapshot
  are copied together, because the guest may wait for any of them.
- **Only sectors in the VM's own overlay need this protection.** Layers below the overlay never
  change, and are copied last.
- **Changes are counted from the new snapshot on as soon as the guest resumes.** If the snapshot
  fails or is cancelled, they are merged with the changes since the previous snapshot. The next
  incremental snapshot then has the same parent as before, and lacks nothing.
- **A guest that shuts down or reboots during the copy does not end it.** The VM is paused, and ends
  or restarts when the snapshot is complete. `kiln stop --force`, a failure of the VM and a client
  that disconnects still cancel the snapshot at once.
- **Until the snapshot is complete, the VM cannot be forked, saved again or have a disk resized.**
  These requests fail with `KILN-E0502`. Pause and resume work.

**Rejected.**

- *Freezing the overlay and adding a new one on top*, as a fork does. The VM would gain a layer with
  each snapshot, and a disk has at most 16. Merging the layers afterwards copies the data once more,
  and the merge has to run beside the guest as well.
- *Copying first, and then again what the guest wrote meanwhile.* The snapshot would be of a later
  instant than its memory, or need a second pause of unknown length.

**Measured** on the lab host, with files on its SATA disk (ext4), by a script. A guest with 256 MiB
of memory printed a line every 0.5 ms or less often, and the pause is the longest gap between two
lines at the host. Both versions ran alternately, 30 runs each. The 95% interval of the median is in
parentheses.

| | Pause before | Pause now | Whole snapshot before | Whole snapshot now |
|---|---:|---:|---:|---:|
| Full, with 100 MiB of disk data | 727 ms (709 to 741) | 201 ms (191 to 212) | 739 ms (721 to 752) | 734 ms (720 to 751) |
| Incremental, with 4 MiB written to disk since the parent | 60 ms (59 to 63) | 19 ms (18 to 20) | 71 ms (69 to 74) | 70 ms (68 to 72) |

**Evidence.** Unit tests hold a write until its sectors are copied, check that these are copied
first, and compare disk and snapshot after writes during 20 copies. Tests with guests on KVM write
to a disk during its copy, cancel a copy and take an incremental snapshot afterwards, and shut down,
reboot and kill the VM during a copy.

**Known limits.**

- The pause still grows with the amount of memory to copy.
  [0107](0107-live-memory-copy-for-snapshots.md) changes that.
- A snapshot stream pauses the VM until the reader has accepted all of it, because the parts of a
  stream have a fixed order. A guest write cannot change that order.
