//! The errors of a machine.

use std::io;
use std::path::PathBuf;

use kiln_acpi::AcpiError;
use kiln_block::DiskError;
use kiln_boot::BootError;
use kiln_bus::BusError;
use kiln_cpu::{ProfileMismatch, UnfitProcessor};
use kiln_host_network::HostNetworkError;
use kiln_hypervisor::HypervisorError;
use kiln_identity::IdentityError;
use kiln_interrupts::InterruptError;
use kiln_memory::MemoryError;
use kiln_net::TapError;
use kiln_passthrough::PassthroughError;
use kiln_pci::PciError;
use kiln_spec::SpecError;
use kiln_user_network::UserNetworkError;
use kiln_vhost::VhostError;
use kiln_vhost_user::BackEndError;
use kiln_virtio::TransportError;
use kiln_vsock::{InvalidGuestCid, ListenError};
use thiserror::Error;

use super::host_support::HostFeature;
use super::pmem_files::PmemError;
use crate::VcpuThreadError;

/// The reason why a machine cannot be created or cannot continue.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MachineError {
    /// The spec is invalid.
    #[error(transparent)]
    Spec(#[from] SpecError),
    /// The hypervisor refused an operation.
    #[error(transparent)]
    Hypervisor(#[from] HypervisorError),
    /// The guest memory cannot be allocated or accessed.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// The kernel or the initramfs cannot be opened.
    #[error("cannot open {}: {source}", path.display())]
    OpenBootFile {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A restored guest has rebooted, but its boot files do not exist on this host.
    #[error("the guest cannot reboot, because its kernel or initramfs does not exist on this host")]
    BootFilesGone,
    /// The saved state of a machine is inconsistent.
    #[error("the saved machine state is invalid: {problem}")]
    WrongState {
        /// The inconsistency.
        problem: &'static str,
    },
    /// The spec requires a feature that Kiln supports only on x86-64.
    #[cfg(target_arch = "aarch64")]
    #[error("{feature} is not supported on aarch64")]
    NotOnAarch64 {
        /// The feature.
        feature: &'static str,
    },
    /// The operating system of this host lacks a feature.
    #[error("{feature} require Linux")]
    NotOnThisSystem {
        /// The feature.
        feature: HostFeature,
    },
    /// The state is from another hypervisor, whose interrupt controller this one cannot continue.
    #[error("the state of the VM requires a host with {system}")]
    OtherHypervisor {
        /// The operating system of the hypervisor.
        system: &'static str,
    },
    /// The saved state of the interrupt controller is invalid, or this host does not support it.
    #[cfg(target_arch = "aarch64")]
    #[error("cannot restore the interrupt controller: {0}")]
    InterruptController(#[source] HypervisorError),
    /// The CPU of this host lacks features that the guest uses.
    #[error(transparent)]
    UnfitProcessor(#[from] UnfitProcessor),
    /// The CPU of this host does not support the CPU profile of the guest.
    #[error(transparent)]
    CpuProfile(#[from] ProfileMismatch),
    /// The spec requires nested virtualization, and KVM does not offer it.
    #[cfg(target_arch = "x86_64")]
    #[error("KVM on this host does not offer nested virtualization")]
    NoNestedVirtualization,
    /// The size of a disk differs from the saved state.
    #[error("the size of the disk `{id}` at {} differs from the snapshot", path.display())]
    DiskChanged {
        /// The ID of the disk.
        id: String,
        /// The path of the disk.
        path: PathBuf,
    },
    /// The MTU of a network differs from the saved state.
    #[error("the MTU of the network card `{id}` differs from the snapshot")]
    NetworkChanged {
        /// The ID of the network card.
        id: String,
    },
    /// The registers of a vhost-user device differ from the saved state.
    #[error("the registers of the vhost-user device `{id}` differ from the snapshot")]
    BackEndChanged {
        /// The ID of the device.
        id: String,
    },
    /// The size of an image differs from the saved state.
    #[error("the size of the image of pmem device `{id}` at {} differs from the snapshot", path.display())]
    PmemChanged {
        /// The ID of the device.
        id: String,
        /// The path of the image.
        path: PathBuf,
    },
    /// The boot files cannot be loaded.
    #[error(transparent)]
    Boot(#[from] BootError),
    /// The kernel or the firmware cannot be read, or is not supported.
    #[error("{}: {source}", path.display())]
    FirstProgram {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: BootError,
    },
    /// The ACPI tables cannot be created.
    #[error(transparent)]
    Acpi(#[from] AcpiError),
    /// The EFI tables cannot be created.
    #[cfg(target_arch = "aarch64")]
    #[error(transparent)]
    Efi(#[from] kiln_efi::EfiError),
    /// A disk cannot be opened.
    #[error("disk `{id}` at {}: {source}", path.display())]
    Disk {
        /// The ID of the disk.
        id: String,
        /// The path of the disk.
        path: PathBuf,
        /// The cause.
        source: DiskError,
    },
    /// The overlay of a disk cannot be opened.
    #[error("overlay of the disk `{id}` at {}: {source}", path.display())]
    Overlay {
        /// The ID of the disk.
        id: String,
        /// The path of the overlay.
        path: PathBuf,
        /// The cause.
        source: DiskError,
    },
    /// The last writes of the guest cannot be written to the overlay of a disk.
    #[error(
        "the overlay of the disk `{id}` at {} lacks the last writes, which the guest has not \
         flushed: {source}",
        path.display()
    )]
    LastWritesLost {
        /// The ID of the disk.
        id: String,
        /// The path of the overlay.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A flush of the guest or a sync for a snapshot has failed for a disk without an overlay or a
    /// pmem device.
    #[error(
        "{device} at {} may lack writes of the guest: {source}",
        path.display()
    )]
    WritesLost {
        /// The name of the device.
        device: String,
        /// The path of the image.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The tap device of a network card cannot be opened.
    #[error("network card `{id}`: {source}")]
    Network {
        /// The ID of the network card.
        id: String,
        /// The cause.
        source: TapError,
    },
    /// The host kernel cannot serve a network card.
    #[error("network card `{id}`: {source}")]
    Vhost {
        /// The ID of the network card.
        id: String,
        /// The cause.
        source: VhostError,
    },
    /// The automatic network of a network card cannot be created.
    #[error("network card `{id}`: {source}")]
    HostNetwork {
        /// The ID of the network card.
        id: String,
        /// The cause.
        source: HostNetworkError,
    },
    /// The userspace network of a card cannot be created.
    #[error("network card `{id}`: {source}")]
    UserNetwork {
        /// The ID of the card.
        id: String,
        /// The cause.
        source: UserNetworkError,
    },
    /// A PCI device of the host cannot be passed through.
    #[error(transparent)]
    HostDevice(#[from] PassthroughError),
    /// The back end of a vhost-user device cannot be used.
    #[error("vhost-user device `{id}` at {}: {source}", socket.display())]
    BackEnd {
        /// The ID of the device.
        id: String,
        /// The path of the socket.
        socket: PathBuf,
        /// The cause.
        source: BackEndError,
    },
    /// The image of a pmem device cannot be used.
    #[error("pmem device `{id}` at {}: {source}", path.display())]
    Pmem {
        /// The ID of the device.
        id: String,
        /// The path of the image.
        path: PathBuf,
        /// The cause.
        source: PmemError,
    },
    /// The guest cannot address all of its memory.
    #[error(
        "the memory and the images of the pmem devices need more than the {bits} bits of the \
         physical addresses of the guest"
    )]
    AddressesTooShort {
        /// The size of the addresses in bits.
        bits: u32,
    },
    /// The images of the pmem devices reach the addresses for large BARs.
    #[error(
        "the images of the pmem devices need guest addresses that are reserved for PCI devices of \
         the host"
    )]
    ImagesTooLarge,
    /// A host directory cannot be shared.
    #[error("shared directory `{tag}` at {}: {source}", path.display())]
    Share {
        /// The tag of the share.
        tag: String,
        /// The path of the directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The vsock socket cannot be created.
    #[error(transparent)]
    Vsock(#[from] ListenError),
    /// The passed file descriptor for the vsock socket is unusable.
    #[error("cannot use {} as the vsock socket: {source}", path.display())]
    VsockDescriptor {
        /// The path that refers to the descriptor.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The vsock CID of the guest is invalid.
    #[error(transparent)]
    GuestCid(#[from] InvalidGuestCid),
    /// The output file of the console cannot be opened.
    #[error("cannot open {} for the console: {source}", path.display())]
    OpenConsole {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The file for the crash dump after a panic cannot be opened.
    #[error("cannot use {} for the crash dump after a panic: {source}", path.display())]
    OpenPanicDump {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The files for the snapshot after a panic cannot be opened.
    #[error("cannot use {} for the snapshot after a panic: {source}", path.display())]
    OpenPanicSnapshot {
        /// The path of the directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The result of a migration is unknown, so the machine must not be used until the VM resumes.
    #[error("the VM may run on the destination of its migration")]
    OwnerUnknown,
    /// The host cannot provide a resource, such as a thread, an open file or random numbers.
    #[error("the host refused {what}: {source}")]
    Exhausted {
        /// The operation, as an infinitive.
        what: &'static str,
        /// The cause.
        source: io::Error,
    },
    /// A vCPU thread does not respond or has failed.
    #[error(transparent)]
    Vcpus(#[from] VcpuThreadError),
    /// A vCPU has shut down after a triple fault.
    #[error("the guest crashed: vCPU {vcpu_index} shut down after a triple fault")]
    GuestShutDown {
        /// The index of the vCPU.
        vcpu_index: usize,
    },
    /// The guest kernel reported a panic, and then reset or powered off the machine.
    #[error("the guest kernel panicked")]
    GuestPanicked,
    /// A vCPU has failed.
    #[error("vCPU {vcpu_index} failed: {source}")]
    VcpuFailed {
        /// The index of the vCPU.
        vcpu_index: usize,
        /// The cause.
        source: HypervisorError,
    },
    /// There are more devices than PCI slots.
    #[error("a VM can have at most {limit} disks, network cards and other devices")]
    TooManyDevices {
        /// The maximum number of devices.
        limit: usize,
    },
    /// The machine was not created for hotplug.
    #[error("the VM does not support hotplug")]
    NotHotpluggable,
    /// Only the process of the VM can access the guest memory.
    #[error(
        "the VM does not support hotplug of vhost-user devices, because its memory is not shared"
    )]
    PrivateMemory,
    /// A device has not completed its requests in time.
    #[error("the {} did not complete its requests in time", name_in_slot(.device.as_deref(), *.slot))]
    DeviceStuck {
        /// The PCI slot of the device.
        slot: u8,
        /// The kind and the ID of the device, if the spec contains it.
        device: Option<String>,
    },
    /// The host kernel does not return the queues of a network card with vhost-net, and may still
    /// access the guest memory.
    #[error("vhost-net does not return the queues of the network card `{card}`: {source}")]
    VhostNotStopped {
        /// The ID of the network card.
        card: String,
        /// The reason.
        source: io::Error,
    },
    /// A device cannot be connected to the guest.
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// The identity of the machine cannot be stored in the guest memory.
    #[error(transparent)]
    Identity(#[from] IdentityError),
    /// The interrupts cannot be connected to the guest.
    #[error(transparent)]
    Interrupts(#[from] InterruptError),
    /// The address ranges of two devices overlap.
    #[error(transparent)]
    Bus(#[from] BusError),
    /// Two devices have the same PCI slot.
    #[error(transparent)]
    Pci(#[from] PciError),
}

impl MachineError {
    /// Returns the constructor for [`Self::Exhausted`]. `what` is the operation, as an infinitive.
    pub(crate) fn exhausted(what: &'static str) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Exhausted { what, source }
    }
}

/// Describes a device by its name, if it has one, and by its PCI slot, which the guest shows too.
fn name_in_slot(device: Option<&str>, slot: u8) -> String {
    format!("{} in PCI slot {slot}", device.unwrap_or("device"))
}
