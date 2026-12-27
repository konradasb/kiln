# 0100: Free page hinting

**Context.** With free page reporting ([0083](0083-balloon.md)), a guest returns free memory about 2
s after it was freed. A snapshot, a fork or an idle VM needs that at once. For this, virtio-balloon
has free page hinting: the host requests a run, and the guest names all of its free memory.

Hinting was designed for live migration, where a hinted page is merely not sent. Discarding the page
is not safe. Under memory pressure, Linux takes hinted blocks back without telling the host, and may
have written to them before the host discards them. Firecracker has hinting as a developer preview,
and [documents this data
loss](https://github.com/firecracker-microvm/firecracker/blob/main/docs/ballooning.md#virtio-balloon-free-page-hinting).
Cloud Hypervisor has no hinting.

**Choice.** Kiln discards a hinted page only if nobody has written to it since before the run:

1. Kiln starts to log written pages: those of the vCPUs with KVM's dirty log, and those of the
   devices with its own bitmap. Incremental snapshots use the same two logs.
2. Kiln requests a run, and waits for the hints for at most 1 s. The hints that have arrived by then
   are valid without the rest.
3. Kiln brings the VM to rest, as for a snapshot, and reads the logs.
4. Kiln discards the hinted pages that are not in the logs, and resumes the VM.
5. Kiln ends the run, so that the guest can use its memory again, and stops the log.

A page that passes step 4 was free when the guest named it, and nobody has written to it since. It
therefore has no contents that the guest needs, even if the guest has allocated it again. A guest
kernel that zeroes or poisons freed pages does so when the run ends, which is after the discard.

- **Hinting is always offered with a balloon.** The driver does nothing until the host requests a
  run, so there is no field for it in the spec.
- **It is an operation of its own:** `POST /v1/vms/{vm}/balloon/reclaim`, or `kiln reclaim`. The
  client decides when the pause is acceptable.
- **The result is the amount of host memory that was freed.** Kiln counts the resident pages of each
  range with `mincore` before it discards the range. A guest also names free memory that it has never
  used, which frees nothing: a 256 MiB guest that had deleted an 80 MiB file named 140 MiB to 152
  MiB, of which 40 MiB to 56 MiB were resident (65 runs, Intel Pentium J5040). `mincore` needs no
  file, so it also works in a jail. For a restored VM, it also counts pages of the snapshot in the
  page cache, which remain there after the discard.
- **Command IDs are random.** A restored or forked guest ignores the last command ID that it knows,
  and the new process does not know which one that is.
- **Changes since the last snapshot are kept.** If the VM tracks changes for incremental snapshots,
  Kiln adds the written pages to them. The log then continues after the run.
- **A hostile guest gains nothing.** It can only name its own memory. Kiln keeps at most 65,536
  ranges for each run, and ignores hints that together exceed the size of the memory.

**Measurement.** By a script on the lab host, not by the benchmark harness: 1 vCPU, 1 GiB of memory,
Linux guest that has written and deleted a 600 MiB file, 5 VMs. The median time of `kiln reclaim` is
28.5 ms, of which about 3 ms are the start of the command. The resident memory of the VM process
falls from 683 MiB to 199 MiB. A second run, with nothing left to discard, takes 11.2 ms.
Firecracker's documentation gives about 200 ms for a run in a 1 GB VM.

**Test of the race.** `writes_after_a_hint_are_preserved` waits for 50 ms between the hints
and the discard, while two processes of the guest fill nearly all of its memory and compare what
they have written. Without the removal of written pages in step 4, the guest finds damaged files in
most rounds.

**Rejected.**

- *`userfaultfd` write protection,* as Firecracker's documentation suggests to its users. Kiln
  already has the dirty log, which needs no handler for each fault.
- *A pause of the VM for the whole run.* The guest has to run in order to name its memory.
- *Reclaiming as part of each snapshot.* It would lengthen the pause of snapshots that gain nothing
  from it.

**Known limits.**

- Linux names only free blocks of 4 MiB. Smaller fragments stay with the guest.
- The log slows the guest down during the run, because its first write to each page then exits to
  KVM.
- A guest without the driver, or without free page hinting in it, returns nothing.
