//! The open files of a machine, except its boot files.
//!
//! A machine is created from open files. Their origin is a separate concern: a new machine opens
//! the files in its spec, but the process of a forked child cannot open files, and inherits them
//! from its parent.

use std::collections::BTreeMap;
use std::mem;
use std::net::Ipv4Addr;
#[cfg(target_os = "linux")]
use std::os::fd::BorrowedFd;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;

use kiln_block::{Disk, RingSupply, SocketTypes};
use kiln_dhcp::Lease;
use kiln_file_server::{Connection, ServerForks, ServerStarter};
#[cfg(target_os = "linux")]
use kiln_fork::end_of;
use kiln_host_network::{HostNetwork, HostRules};
use kiln_image::Image;
use kiln_net::{FrameStream, Link, Tap};
use kiln_packet_filter::Surroundings;
use kiln_passthrough::PassthroughError;
use kiln_spec::{NetworkSpec, VmSpec};
use kiln_vfio_files::HostDeviceFiles;
use kiln_vhost::{VhostError, VhostFile, VhostNet};
use kiln_vsock::{UnboundSocket, VsockSocket};
#[cfg(target_os = "linux")]
use rustix::process::getpid;

use super::connected_console::{console_worker, open_console};
use super::disk_files::open_disk;
use super::panic_target::open_panic_target;
use super::passed_files::PassedFiles;
use super::pmem_files::open_pmem;
use super::provisions::Groundwork;
use super::shares;
use super::virtio_devices::open_network;
use super::workers::first_worker;
use super::{DiskIdentity, MachineError, RestoredDisks};
use crate::console::ConsoleFiles;
use crate::snapshot::SnapshotTarget;

/// The origin of the disk contents.
pub(super) enum DiskOrigin {
    /// The files in the spec. Overlays may not exist yet.
    New,
    /// The files in the spec, for a guest that has already run. Some of its writes may be in
    /// snapshots.
    Saved {
        /// The files in the snapshots.
        disks: RestoredDisks,
        /// The identities of the disks in the newest snapshot.
        identities: Vec<DiskIdentity>,
    },
}

/// The open files of a machine.
pub(super) struct HostFiles {
    /// KVM, and the resources that were created in advance.
    pub(super) groundwork: Groundwork,
    /// The console files, if any.
    pub(super) console: Option<ConsoleFiles>,
    /// The files for a crash dump or a snapshot after a panic of the guest, if there are any. No
    /// child inherits them.
    pub(super) panic_target: Option<SnapshotTarget>,
    /// The files of the virtio devices.
    pub(super) devices: DeviceFiles,
}

/// The files of the virtio devices.
pub(super) struct DeviceFiles {
    /// The disks, in the order of the spec.
    pub(super) disks: Vec<Disk>,
    /// The source of the `io_uring` instances of the disks, and of new connections to the disk
    /// servers of disks that were added to the running VM.
    pub(super) rings: Arc<RingSupply>,
    /// The networks, in the order of the spec.
    pub(super) networks: Vec<OpenNetwork>,
    /// The connections to the file servers of shared directories, in the order of the spec.
    pub(super) shares: Vec<Connection>,
    /// The starter of the file servers of directories that are added to the running VM, if it
    /// supports hotplug.
    pub(super) starter: Option<ServerStarter>,
    /// The Unix socket of the vsock device, if there is one.
    pub(super) vsock: Option<VsockSocket>,
    /// The images of the pmem devices, in the order of the spec.
    pub(super) pmem: Vec<Image>,
    /// The PCI devices of the host, in the order of the spec.
    pub(super) host_devices: Vec<HostDeviceFiles>,
}

/// The connections to the processes that serve only this machine. They are forked from this
/// process, before the allocation of the guest memory or while the memory is excluded from forks.
/// Otherwise the memory would become copy-on-write, and the first write of the guest to each page
/// would cause a page fault.
pub(super) struct Servers {
    /// The file servers of the shared directories, in the order of the spec.
    pub(super) files: Vec<Connection>,
    /// The starter of the file servers of directories that are added to the running VM, if it
    /// supports hotplug.
    pub(super) starter: Option<ServerStarter>,
    /// The source of the `io_uring` instances of the disks, and of new connections to the disk
    /// servers of disks that were added to the running VM.
    pub(super) rings: Arc<RingSupply>,
}

impl Servers {
    /// Starts the servers that a spec requires.
    ///
    /// # Errors
    ///
    /// Fails if a shared directory cannot be opened, or if the host cannot create a process.
    pub(super) fn start(spec: &VmSpec, passed: &PassedFiles) -> Result<Self, MachineError> {
        let (rings, end_of_ring_server) = if Self::need_rings(spec) {
            // A client can then add vhost-user devices, whose back ends have streams.
            let types = if spec.lifecycle.hotplug && spec.has_shared_memory() {
                SocketTypes::MessagesAndStreams
            } else {
                SocketTypes::Messages
            };
            RingSupply::with_server(types).map_err(MachineError::exhausted("to start a process"))?
        } else {
            (RingSupply::until_confinement(), None)
        };
        let forks = shares::forks_of_servers(spec);
        let end_of_vms = match forks {
            // The ring server ends after the processes of this VM and of all its forks.
            ServerForks::Allowed => end_of_ring_server,
            ServerForks::Refused if spec.lifecycle.hotplug || !spec.shares.is_empty() => {
                end_of_this_process()
            }
            ServerForks::Refused => None,
        };
        let files = shares::start_servers(spec, passed, end_of_vms.as_ref().map(AsFd::as_fd))?;
        let starter = spec.lifecycle.hotplug;
        let starter = starter.then(|| ServerStarter::start(forks, end_of_vms));
        let starter = starter.transpose();
        Ok(Self {
            files,
            starter: starter.map_err(MachineError::exhausted("to start a process"))?,
            rings: Arc::new(rings),
        })
    }

    /// Returns whether a machine with this spec has any server.
    pub(super) fn are_needed_by(spec: &VmSpec) -> bool {
        !spec.shares.is_empty() || Self::need_rings(spec)
    }

    /// Returns whether the machine may create disks after its confinement. Only the ring server can
    /// then create rings, and connect to disk servers.
    fn need_rings(spec: &VmSpec) -> bool {
        spec.lifecycle.forkable || spec.lifecycle.hotplug
    }
}

/// Returns a file that becomes readable when this process ends. Without it, the file servers rely
/// on the end of their connections.
#[cfg(target_os = "linux")]
fn end_of_this_process() -> Option<OwnedFd> {
    end_of(getpid()).unwrap_or_else(|error| {
        log::debug!("the host does not report the end of this process: {error}");
        None
    })
}

/// Returns nothing, because a forked process does not inherit such a file on macOS.
#[cfg(target_os = "macos")]
fn end_of_this_process() -> Option<OwnedFd> {
    None
}

/// The open network of a network card.
pub(super) struct OpenNetwork {
    /// The host side of the link.
    pub(super) link: Link,
    /// The connections to vhost-net, one for each queue pair, if the host kernel is to serve the
    /// card.
    pub(super) vhost: Vec<VhostNet>,
    /// The files for these connections, if a client has passed them. [`Self::connect_to_vhost`]
    /// uses them.
    pub(super) vhost_files: Vec<VhostFile>,
    /// The firewall rules of an automatic network.
    pub(super) rules: Option<HostRules>,
    /// The address at which the host reaches the guest.
    pub(super) address: Option<Ipv4Addr>,
    /// The configuration that the guest can request by DHCP. The request is a broadcast, which the
    /// packet filter would not let through to a server outside this process.
    pub(super) lease: Option<Lease>,
    /// The addresses for the packet filter. Only networks that Kiln manages have them.
    pub(super) surroundings: Option<Surroundings>,
}

/// The lease on a network that Kiln manages.
const GUEST_LEASE: Lease = Lease {
    address: NetworkSpec::GUEST_ADDRESS,
    prefix: NetworkSpec::PREFIX,
    gateway: NetworkSpec::GATEWAY,
};

impl OpenNetwork {
    /// Returns a network that Kiln does not manage.
    fn of_link(link: Link) -> Self {
        Self {
            link,
            vhost: Vec::new(),
            vhost_files: Vec::new(),
            rules: None,
            address: None,
            lease: None,
            surroundings: None,
        }
    }

    /// Connects this process to vhost-net with the passed files. The kernel then accesses the
    /// memory of this process, so the child of a fork must call this method itself.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses a connection. The network then has no connections.
    pub(super) fn connect_to_vhost(&mut self) -> Result<(), VhostError> {
        let files = mem::take(&mut self.vhost_files).into_iter();
        let connections = files.map(VhostFile::connect).collect::<Result<_, _>>()?;
        self.vhost = connections;
        Ok(())
    }
}

impl From<Tap> for OpenNetwork {
    fn from(tap: Tap) -> Self {
        Self::of_link(tap.into())
    }
}

impl From<FrameStream> for OpenNetwork {
    fn from(stream: FrameStream) -> Self {
        Self {
            lease: Some(GUEST_LEASE),
            // The source address of connections to published ports is the gateway.
            surroundings: Some(Surroundings {
                host: NetworkSpec::GATEWAY,
                name_server: NetworkSpec::GATEWAY,
            }),
            ..Self::of_link(stream.into())
        }
    }
}

impl From<HostNetwork> for OpenNetwork {
    fn from(network: HostNetwork) -> Self {
        Self {
            rules: Some(network.rules),
            address: Some(network.address),
            lease: Some(GUEST_LEASE),
            surroundings: Some(Surroundings {
                host: HostNetwork::host_for(network.address),
                name_server: NetworkSpec::GATEWAY,
            }),
            ..Self::of_link(network.tap.into())
        }
    }
}

impl HostFiles {
    /// Opens the files in a spec. `terminal` contains the console files for a terminal, `disks` is
    /// the origin of the disk contents, `servers` contains the connections to other processes, and
    /// `passed` contains the passed file descriptors that the spec refers to. `networks` contains
    /// the automatic networks that already exist, by the ID of the network card.
    ///
    /// # Errors
    ///
    /// Fails if a file does not exist, or if this process has no permission to open it.
    pub(super) fn open(
        spec: &VmSpec,
        mut groundwork: Groundwork,
        terminal: Option<ConsoleFiles>,
        disks: &DiskOrigin,
        servers: Servers,
        passed: &PassedFiles,
        mut networks: BTreeMap<String, HostNetwork>,
    ) -> Result<Self, MachineError> {
        // A valid spec contains the socket.
        let vsock_path = spec
            .vsock
            .as_ref()
            .and_then(|vsock| vsock.socket.as_deref());
        let host_devices = spec.host_devices.iter().map(|device| device.address);
        let unbound = groundwork.vsock_socket.take();
        Ok(Self {
            groundwork,
            console: open_console(&spec.serial, terminal, passed)?,
            panic_target: open_panic_target(spec, passed)?,
            devices: DeviceFiles {
                disks: spec
                    .disks
                    .iter()
                    .map(|disk| open_disk(disk, disks, &spec.memory, passed))
                    .collect::<Result<_, _>>()?,
                networks: spec
                    .networks
                    .iter()
                    .map(|card| open_network(card, passed, &mut networks))
                    .collect::<Result<_, _>>()?,
                rings: servers.rings,
                shares: servers.files,
                starter: servers.starter,
                vsock: vsock_path
                    .map(|path| vsock_socket(path, passed, unbound))
                    .transpose()?,
                pmem: spec
                    .pmem
                    .iter()
                    .map(|device| open_pmem(device, passed))
                    .collect::<Result<_, _>>()?,
                host_devices: HostDeviceFiles::open(&host_devices.collect::<Vec<_>>())
                    .map_err(PassthroughError::from)?,
            },
        })
    }

    /// Starts the threads that every machine with these files needs, unless they were started in
    /// advance. The threads become ready while the caller creates the devices.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn start_workers(&mut self) -> Result<(), MachineError> {
        let groundwork = &mut self.groundwork;
        if self.console.is_some() && groundwork.console_worker.is_none() {
            groundwork.console_worker = Some(console_worker()?);
        }
        if groundwork.device_worker.is_none() {
            groundwork.device_worker = Some(first_worker()?);
        }
        Ok(())
    }

    /// Returns the file descriptors that a child keeps.
    #[cfg(target_os = "linux")]
    pub(super) fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let console = self.console.iter().flat_map(ConsoleFiles::files);
        console
            .chain(self.devices.files())
            .chain(self.groundwork.hypervisor.file())
    }
}

/// Opens or creates the Unix socket of the vsock device. `unbound` was created in advance, if
/// possible.
fn vsock_socket(
    path: &Path,
    passed: &PassedFiles,
    unbound: Option<UnboundSocket>,
) -> Result<VsockSocket, MachineError> {
    let failed = |source| MachineError::VsockDescriptor {
        path: path.to_owned(),
        source,
    };
    if let Some(socket) = passed.duplicate(path).map_err(failed)? {
        return VsockSocket::from_passed(socket).map_err(failed);
    }
    Ok(match unbound {
        Some(socket) => VsockSocket::listen_on(socket, path)?,
        None => VsockSocket::listen(path)?,
    })
}

impl DeviceFiles {
    /// Returns the addresses at which the host reaches the guest, by the ID of the network card.
    pub(super) fn addresses(&self, spec: &VmSpec) -> BTreeMap<String, Ipv4Addr> {
        let networks = spec.networks.iter().zip(&self.networks);
        networks
            .filter_map(|(card, network)| Some((card.id.clone()?, network.address?)))
            .collect()
    }

    /// Returns all file descriptors.
    #[cfg(target_os = "linux")]
    fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let disks = self.disks.iter().flat_map(Disk::files);
        let links = self
            .networks
            .iter()
            .flat_map(|network| network.link.files());
        let rules = self
            .networks
            .iter()
            .filter_map(|network| network.rules.as_ref());
        let vhost_files = self
            .networks
            .iter()
            .flat_map(|network| &network.vhost_files);
        let vsock = self.vsock.iter().map(AsFd::as_fd);
        disks
            .chain(self.rings.socket())
            .chain(links)
            .chain(rules.map(AsFd::as_fd))
            .chain(vhost_files.map(AsFd::as_fd))
            .chain(self.shares.iter().map(AsFd::as_fd))
            .chain(self.starter.iter().map(AsFd::as_fd))
            .chain(vsock)
            .chain(self.pmem.iter().flat_map(Image::files))
            .chain(self.host_devices.iter().flat_map(HostDeviceFiles::files))
    }
}
