# 0080: Memory state of a VM

**Context.** A lazily restored VM runs before all of its memory has been loaded. An operator of many
VMs has to know when a VM's memory server can be shut down, and which files must be kept. Cloud
Hypervisor reports that a restore is still in progress only in the text of an error message.

**Choice.** A VM has `memory`, with a `state` and, if some memory is missing, the amount:

- **States.** **`resident`** needs nothing. **`restoring`** needs its source until the remaining
  memory has arrived. **`mapped`** needs the files of its snapshots for the lifetime of the VM. Most
  restores result in `mapped` ([decision 0069](0069-a-snapshot-is-mapped-as-memory.md)). Reporting
  it as `resident` would lead people to delete files that a guest still reads.
- **An event, `memory-restored`,** is emitted when no memory is missing any more. Clients do not
  have to poll. A mapped VM never emits it.
- **An object with an optional field,** not a separate variant for each state. SDK generators
  produce a plain type from the former and nothing useful from the latter.
- **Guest memory does its own accounting.** Each provider of part of the memory reports how much it
  provided. Reading the state is therefore a load of two numbers, not a query to the thread that
  provides memory. That thread never waits on anyone.

A stopped VM has no `memory`, because none of its memory is left.
