//! Names of the features that a Kiln process supports.
//!
//! Clients check for a feature name instead of comparing versions, because the same version can
//! support fewer features on another host. `docs/INTERFACE.md` describes every name, and a test
//! compares it with this list.

use std::fmt::{self, Display, Formatter};

/// Defines the features and the list of all features.
macro_rules! features {
    ($($(#[$documentation:meta])* $name:ident = $text:literal,)*) => {
        /// A feature that depends on the version of Kiln or on the host. A name never changes its
        /// meaning.
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        #[non_exhaustive]
        pub enum Feature {
            $($(#[$documentation])* $name,)*
        }

        impl Feature {
            /// All features.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// Returns the name.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => $text,)*
                }
            }
        }
    };
}

features! {
    /// Disk images in files.
    Disk = "disk",
    /// Copy-on-write overlays, which leave the disk image unchanged.
    DiskOverlay = "disk.overlay",
    /// Overlays that are deleted with the VM.
    TemporaryDiskOverlay = "disk.temporary-overlay",
    /// Disks that are larger than their image, and resize of disks with an overlay.
    DiskSize = "disk.size",
    /// Resize of disks of a running VM.
    DiskResize = "disk.resize",
    /// Disks from which the guest can discard sectors.
    DiskDiscard = "disk.discard",
    /// Disks with several queues.
    DiskQueues = "disk.queues",
    /// Disks that bypass the page cache of the host.
    DiskDirectIo = "disk.direct-io",
    /// Disk images that a disk server fetches on demand.
    DiskServer = "disk.server",
    /// Network cards on an existing tap device.
    TapNetwork = "network.tap",
    /// Networks that Kiln creates.
    AutomaticNetwork = "network.automatic",
    /// Networks that a client has created for a new or restored VM, and passes with the request.
    PassedNetwork = "network.passed",
    /// Userspace networks, which require no privileges.
    UserNetwork = "network.user",
    /// Network cards with several queue pairs.
    NetworkQueues = "network.queues",
    /// Network cards that the host kernel serves with vhost-net.
    NetworkVhost = "network.vhost",
    /// Egress restrictions for networks that Kiln creates.
    NetworkReach = "network.reach",
    /// Domain names in egress restrictions.
    NetworkReachNames = "network.reach-names",
    /// Shared host directories over virtio-fs.
    SharedDirectory = "share",
    /// Extended attributes in shared directories.
    ShareExtendedAttributes = "share.extended-attributes",
    /// Addition and removal of shared directories of a running VM.
    ShareHotplug = "share.hotplug",
    /// Virtio devices that other processes implement (vhost-user).
    VhostUser = "vhost-user",
    /// Addition and removal of vhost-user devices of a running VM.
    VhostUserHotplug = "vhost-user.hotplug",
    /// Images that the guest accesses as persistent memory (virtio-pmem).
    Pmem = "pmem",
    /// Addition and removal of pmem devices of a running VM.
    PmemHotplug = "pmem.hotplug",
    /// PCI devices of the host that the guest uses with its own drivers (VFIO).
    HostDevice = "host-device",
    /// Metadata service for the guest, over HTTP.
    Metadata = "metadata",
    /// vsock connections between the guest and host programs.
    Vsock = "vsock",
    /// vsock connections to the guest over the API.
    VsockApi = "vsock.api",
    /// Pause and resume.
    Pause = "pause",
    /// Shutdown request to the guest.
    ShutDown = "shutdown",
    /// Console access over the API.
    Console = "console",
    /// Event streams.
    Events = "events",
    /// Metrics.
    Metrics = "metrics",
    /// Console output to a FIFO.
    SerialFifo = "serial.fifo",
    /// Console output to a file of limited size.
    SerialKeep = "serial.keep",
    /// CPU profiles, which restrict the CPU features of a guest so that it can move to other hosts.
    CpuProfile = "cpu.profile",
    /// Nested virtualization: guests that run VMs themselves.
    NestedVirtualization = "cpu.nested-virtualization",
    /// The Hyper-V interface, for Windows guests.
    HyperV = "cpu.hyper-v",
    /// Change of the number of vCPUs of a running VM.
    CpuHotplug = "cpu.hotplug",
    /// Memory balloon.
    Balloon = "balloon",
    /// Immediate reclaim of the guest's free memory.
    BalloonReclaim = "balloon.reclaim",
    /// Memory resize of a running VM.
    MemoryGrowth = "memory.growth",
    /// Choice of the host pages for guest memory, and their allocation before the start.
    HugePages = "memory.huge-pages",
    /// Rate limits for disks, networks and the console.
    RateLimits = "rate-limits",
    /// Rate limit changes of a running VM.
    RateLimitChanges = "rate-limits.change",
    /// Addition and removal of disks, network cards and PCI devices of the host of a running VM.
    Hotplug = "hotplug",
    /// Choice whether the VM process exits when the VM stops.
    OnStop = "on-stop",
    /// Deadline at which the VM is paused or stopped unless a client extends it.
    Deadline = "deadline",
    /// Continuation of the VM after a guest reboot, and restart of a stopped VM.
    Restart = "restart",
    /// Snapshots, and restore in another process.
    Snapshot = "snapshot",
    /// Incremental snapshots.
    IncrementalSnapshot = "snapshot.incremental",
    /// Snapshots that include the writes to the disks.
    SnapshotDisks = "snapshot.disks",
    /// Restore with disks from a disk server, and disk servers for `layers`.
    SnapshotDiskServer = "snapshot.disk-server",
    /// Snapshot streams to and from a pipe or a socket.
    SnapshotStream = "snapshot.stream",
    /// Snapshots at a panic of the guest kernel.
    PanicSnapshot = "snapshot.panic",
    /// Crash dumps for debuggers of the guest kernel.
    Dump = "dump",
    /// Debuggers of the guest kernel, with the remote protocol of GDB.
    Debugger = "debugger",
    /// Working sets, which are loaded first after a restore, and their recording.
    WorkingSet = "snapshot.working-set",
    /// Restore with memory from a memory server.
    MemoryServer = "snapshot.memory-server",
    /// Forks of a running VM.
    Fork = "fork",
    /// Confinement of the VM process: a guest that compromises it cannot open files.
    PathRules = "confinement.paths",
    /// Creation of jails by this process.
    Jail = "jail",
}

impl Display for Feature {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_feature_is_documented_and_no_other() {
        let page = include_str!("../../../docs/INTERFACE.md");
        let (_, section) = page.split_once("\n#### Features\n").unwrap();
        let (section, _) = section.split_once("\n#").unwrap();
        let rows = section.lines().filter_map(|line| line.strip_prefix("| `"));
        let documented: Vec<_> = rows.map(|row| row.split_once('`').unwrap().0).collect();
        let names: Vec<_> = Feature::ALL.iter().map(|feature| feature.name()).collect();
        assert_eq!(documented, names);
    }
}
