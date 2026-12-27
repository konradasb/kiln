# 0096: Tenant boundary of shared host memory

**Context.** VMs share host memory in two ways. Clones of a fork share the parent's pages until one
of them writes. VMs restored from the same files with `--load lazy`, the default, share the page
cache ([0069](0069-a-snapshot-is-mapped-as-memory.md)). Guests can observe both. The time that a
write takes shows whether a page is shared, and the time that a read takes shows whether another
guest has read the page (Flush+Reload). The service Vers Burst keeps one read-only base for each
virtual private cloud, and claims to share no host memory between tenants.

**Choice.** The files define the boundary, and the threat model documents it.

- **A sharing domain is a copy of the snapshot's files.** The page cache belongs to the inode. VMs
  that restore different copies of the same snapshot share no guest memory. A reflink copy
  (`cp --reflink=always`) has a page cache of its own too, and takes no additional disk space at
  first. Hard links and bind mounts do not separate anything, because they lead to the same inode.
- **A family of forks is one tenant**, as before. A clone always shares memory with its parent.
- **`--load eager` shares nothing**, at the cost of a complete copy of guest memory for each VM.

**Rejected.**

- *A sharing key on restore and fork.* Kiln has no daemon and does not know which VMs exist on the
  host. A key would therefore have to create and name a copy of the files, and somebody would have
  to delete it. The program that places VMs on hosts already knows the tenants and can do that.
- *`--load eager` as the default.* Most users have one tenant for each snapshot. They would lose
  fast restores and shared memory.
- *A fork that copies all memory.* A restore with `--load eager` already provides this.

**Costs.** The first restore for each tenant on a host reads the files from the disk. Each copy that
is in use occupies its own page cache.
