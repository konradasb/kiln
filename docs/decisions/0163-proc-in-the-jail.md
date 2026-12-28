# 0163: `/proc` in the jail

**Context.** Kiln reads its own page table from `/proc/self/pagemap` for two purposes:

- A full snapshot skips the memory that the guest never used. Without the page table, Kiln reads all
  of the guest memory, which takes 45 ms for each 512 MiB on the lab host.
- `kiln snapshot record` finds the working set of a restored guest
  ([0070](0070-a-restore-reads-the-working-set-ahead.md)).

A jail ([0032](0032-the-jailer.md)) had no `/proc`. Snapshots of jailed VMs were therefore slower,
and a working set could only be recorded outside the jail.

**Choice.** `kiln jail` mounts a process file system in the jail, after the change of the root
directory. Its options restrict it to the page table and the other files of the VM process:

- `hidepid=ptraceable` hides every process that the reader may not trace, so all processes of other
  users.
- `subset=pid` removes all files that do not belong to a process, such as `/proc/cpuinfo` and
  `/proc/sys`.
- The mount is read-only. The process can therefore not write to `/proc/self/mem` or change its own
  settings.

A read-only root directory without the directory `proc` stays usable. The VM then works as before,
with the two limits above.

**Rejected.**

- *Pass an open page table to the jailed process.* The open file belongs to the memory of the
  process that opened it. The jailed process executes Kiln again, which replaces this memory.
- *Bind `/proc/PID/pagemap` into the jail.* The kernel updates the owner of such a file only when it
  looks up the name. After the change of the user, the bound file still belongs to root, and the
  process cannot open it.

**Costs.** The mount takes 24 µs (median of 60, Intel Pentium J5040), and the jail contains more
files. A guest that takes over the process cannot open them while the [seccomp
filters](../threat-model.md#defences) hold, because no thread may open a file after the start of the
guest. The files reveal nothing about other processes.

**Forked VMs.** The process of a forked VM inherits the filters of the parent, and cannot open its
own page table. For a full snapshot, it finds the used memory with `mincore` instead. This call does
not distinguish a page in swap space from a page that was never used, so Kiln uses it only if the
host has no swap space. The snapshot of a forked guest with 512 MiB then takes 13.9 ms instead of
37.8 ms (medians of 5 runs, Linux VM on an Apple M4, snapshot on tmpfs). With swap space,
a forked VM still reads all of its memory.
