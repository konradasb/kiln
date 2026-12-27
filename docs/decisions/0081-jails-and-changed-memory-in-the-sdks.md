# 0081: Jails and changed memory in the SDKs

**Context.** A platform may run each VM in a pre-filled jail, on a network block device, and store
snapshots as chunks in object storage. A test now does all of that with the Go SDK. The test needed
two features that were available only through the command line and a document.

**Choice.**

- **`LaunchInJail` in Go and `launch_in_jail` in Python** start `kiln jail`. A jail is a value with
  the same settings as the command, and it maps paths in the jail to their location on the host. The
  SDK does not fill the jail, because platforms differ in which files they link, copy or create as
  device nodes. It does not remove the jail either.
- **`SnapshotMemory` in Go** reports which parts of memory a snapshot contains. Relying on the holes
  in the sparse file is easy but wrong, because a page that became zero can be a hole
  ([the format](../snapshot-format.md)). The library reads the map and verifies its checksum, so
  callers do not need to know this. Python will get it when someone stores chunks from Python.

**Networking findings from the test.** A restored guest still has the MAC address of its previous
tap device. If the new tap device has a different address, no traffic reaches the host until the
guest sends another ARP request, which took more than five seconds. A platform therefore assigns the
same MAC address to all its tap devices.

**The test** (`TestAPlatformMovesAndForksCheckpoints`) boots a VM in a jail with a network
namespace, a cgroup, a console on a FIFO and a disk that the test itself serves to the kernel. The
VM then goes through these steps:

1. It goes to standby.
2. It resumes in another jail, with memory from a memory server.
3. It is checkpointed again before all of its memory has arrived.
4. Two other VMs resume from that checkpoint.

The test checks the memory, disk and network of each VM. It also checks that a write the guest never
flushed is on the disk by the time the snapshot exists.
