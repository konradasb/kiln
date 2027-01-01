//! The error codes and the fixes for machine errors. They are defined here, because the libraries
//! do not depend on the user interface.

use std::io::{self, ErrorKind};
use std::path::Path;

use kiln_block::{ConversionError, DiskError, OverlayError, ServerError};
use kiln_boot::BootError;
use kiln_error_codes::ErrorCode;
use kiln_hypervisor::HypervisorError;
use kiln_identity::IdentityError;
use kiln_image::{AlignmentError, ImageError};
use kiln_interrupts::InterruptError;
use kiln_memory::MemoryError;
use kiln_spec::{PassedPath, descriptor_in};
use kiln_user_network::UserNetworkError;
use kiln_vhost_user::BackEndError;
use kiln_virtio::TransportError;

use super::MachineError;
use super::host_support::HostFeature;
use super::pmem_files::PmemError;
use crate::VcpuThreadError;

mod shortage;

pub(crate) use shortage::is_host_exhausted;
use shortage::lacks_files;

impl MachineError {
    /// Returns the error code. Whatever failed, a lack of files or memory on the host is the cause
    /// to fix. A lack of memory for an `io_uring` is an exception, because the documentation of its
    /// code covers this lack.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self.code_of_operation() {
            ErrorCode::NoIoUring if !lacks_files(self) => ErrorCode::NoIoUring,
            _ if is_host_exhausted(self) => ErrorCode::HostExhausted,
            code => code,
        }
    }

    /// Returns the code for the failed operation, without regard to a lack of resources.
    fn code_of_operation(&self) -> ErrorCode {
        match self {
            Self::Spec(error) => error.code(),
            Self::Hypervisor(HypervisorError::CounterFrequency { .. })
            | Self::WrongState { .. }
            | Self::DiskChanged { .. }
            | Self::NetworkChanged { .. }
            | Self::BackEndChanged { .. }
            | Self::PmemChanged { .. }
            | Self::Transport(
                TransportError::WrongState | TransportError::MissingFeatures { .. },
            )
            | Self::Interrupts(InterruptError::WrongState)
            | Self::Vcpus(VcpuThreadError::Restore { .. }) => ErrorCode::StateNotRestorable,
            Self::Hypervisor(error) | Self::Identity(IdentityError::Hypervisor(error)) => {
                of_hypervisor(error)
            }
            Self::UnfitProcessor(_) => ErrorCode::StateNotRestorable,
            Self::CpuProfile(_) => ErrorCode::CpuProfileNotMet,
            #[cfg(target_arch = "x86_64")]
            Self::NoNestedVirtualization => ErrorCode::NestedVirtualizationNotOffered,
            #[cfg(target_arch = "aarch64")]
            Self::NotOnAarch64 { .. } => ErrorCode::InvalidValue,
            Self::NotOnThisSystem { .. } => ErrorCode::InvalidValue,
            Self::OtherHypervisor { .. } => ErrorCode::StateNotRestorable,
            #[cfg(target_arch = "aarch64")]
            Self::InterruptController(_) => ErrorCode::StateNotRestorable,
            Self::OpenBootFile { .. } | Self::BootFilesGone => ErrorCode::KernelNotRead,
            Self::Memory(MemoryError::Lost { cause }) if is_of_server(cause) => {
                ErrorCode::MemoryNotServed
            }
            Self::Memory(MemoryError::Lost { cause }) if is_of_image(cause) => ErrorCode::ImageLost,
            Self::Memory(MemoryError::Lost { .. }) => ErrorCode::SnapshotNotRead,
            Self::Boot(error) | Self::FirstProgram { source: error, .. } => of_boot(error),
            Self::Acpi(_) => ErrorCode::GuestMemoryTooSmall,
            #[cfg(target_arch = "aarch64")]
            Self::Efi(_) => ErrorCode::GuestMemoryTooSmall,
            Self::Disk { source, .. } | Self::Overlay { source, .. } => of_disk(source),
            Self::Network { source, .. } => source.code(),
            Self::Vhost { .. } => ErrorCode::VhostNotOffered,
            Self::HostDevice(error) => error.code(),
            Self::BackEnd { .. } => ErrorCode::BackEndNotUsable,
            Self::AddressesTooShort { .. } | Self::ImagesTooLarge => ErrorCode::AddressesTooShort,
            Self::Pmem { source, .. } => match source {
                PmemError::Image(error) => of_image(error),
                PmemError::PartialUnit { .. } => ErrorCode::ImageSizeNotSupported,
                PmemError::Map(_) => ErrorCode::HostExhausted,
            },
            Self::HostNetwork { .. } => ErrorCode::NetworkNotMade,
            Self::UserNetwork { .. } => ErrorCode::UserNetworkNotMade,
            Self::Share { .. } => ErrorCode::ShareNotServed,
            Self::Vsock(_) | Self::VsockDescriptor { .. } => ErrorCode::VsockSocketNotMade,
            Self::OpenConsole { .. } => ErrorCode::ConsoleNotOpened,
            Self::OpenPanicDump { .. } => ErrorCode::PanicDumpNotOpened,
            Self::OpenPanicSnapshot { .. } => ErrorCode::PanicSnapshotNotOpened,
            Self::OwnerUnknown => ErrorCode::MigrationOutcomeUnknown,
            Self::Memory(_)
            | Self::LastWritesLost { .. }
            | Self::WritesLost { .. }
            | Self::Identity(IdentityError::Memory(_))
            | Self::Exhausted { .. }
            | Self::Vcpus(VcpuThreadError::Start { .. }) => ErrorCode::HostExhausted,
            Self::TooManyDevices { .. } | Self::GuestCid(_) => ErrorCode::InvalidValue,
            Self::Vcpus(
                VcpuThreadError::Interrupt { source, .. }
                | VcpuThreadError::Reset { source, .. }
                | VcpuThreadError::Withhold { source, .. }
                | VcpuThreadError::Save { source, .. }
                | VcpuThreadError::Debug { source, .. },
            )
            | Self::VcpuFailed { source, .. } => of_hypervisor(source),
            Self::GuestShutDown { .. } => ErrorCode::GuestShutDown,
            Self::GuestPanicked => ErrorCode::GuestPanicked,
            Self::NotHotpluggable | Self::PrivateMemory => ErrorCode::NotHotpluggable,
            Self::DeviceStuck { .. } | Self::VhostNotStopped { .. } => ErrorCode::DeviceStuck,
            Self::Vcpus(_)
            | Self::Transport(_)
            | Self::Identity(_)
            | Self::Interrupts(_)
            | Self::Bus(_)
            | Self::Pci(_) => ErrorCode::Internal,
        }
    }

    /// Returns the fix, if the text of the error does not contain it.
    #[must_use]
    pub fn fix(&self) -> Option<String> {
        match self {
            Self::Spec(error) => error.fix(),
            // The other fixes are for different causes.
            Self::Disk { .. } | Self::Overlay { .. } | Self::BackEnd { .. }
                if is_host_exhausted(self) =>
            {
                None
            }
            Self::DiskChanged { .. } | Self::PmemChanged { .. } => Some(
                "use the image in its state at the time of the snapshot, because the guest depends \
                 on its contents"
                    .to_owned(),
            ),
            Self::Disk {
                source: DiskError::Server(ServerError::Connect { .. }),
                ..
            } => Some("start the disk server before the VM".to_owned()),
            Self::Disk {
                source: DiskError::Server(ServerError::NotGreeted | ServerError::NotADirectory),
                ..
            } => Some("add the disk with the program `kiln` or an SDK".to_owned()),
            Self::Disk {
                source: DiskError::Server(_),
                ..
            } => Some("check the log of the disk server".to_owned()),
            Self::Disk { path, source, .. } => fix_of_direct_io(path, source),
            Self::Overlay { path, source, .. } => fix_of_overlay(path, source),
            Self::LastWritesLost { .. } => Some(
                "check the free space and the state of the storage; the overlay contains all \
                 flushed writes"
                    .to_owned(),
            ),
            Self::WritesLost { .. } => Some("check the storage and the file system".to_owned()),
            Self::Hypervisor(HypervisorError::CounterFrequency { .. }) => Some(
                "restore the VM on a host with the same counter frequency, or on an x86-64 host with \
                 TSC scaling"
                    .to_owned(),
            ),
            Self::UnfitProcessor(_) => Some(
                "restore the VM on a host with the same CPU model and kernel, or create new VMs with \
                 a CPU profile that all hosts support (`kiln cpu --help`)"
                    .to_owned(),
            ),
            Self::CpuProfile(_) => Some(
                "`kiln cpu profile` prints the profile of this host, and `kiln cpu common` creates \
                 a profile for several hosts"
                    .to_owned(),
            ),
            Self::UserNetwork {
                source: UserNetworkError::NotInstalled | UserNetworkError::Outdated,
                ..
            } => Some(kiln_user_network::INSTALLATION.to_owned()),
            Self::NotOnThisSystem {
                feature: HostFeature::HostNetworks,
            } => Some("use the backend `user`, as in `--net backend=user`".to_owned()),
            Self::NetworkChanged { .. } => {
                Some("set the same MTU for the tap device with `ip link set mtu`".to_owned())
            }
            Self::BackEndChanged { .. } => Some(
                "start the back end with the same device and the same options as for the saved VM"
                    .to_owned(),
            ),
            Self::HostDevice(error) => error.fix(),
            Self::AddressesTooShort { .. } | Self::ImagesTooLarge => Some(
                "reduce `memory.size`, `memory.max` or the images, or use a host with longer \
                 addresses"
                    .to_owned(),
            ),
            Self::PrivateMemory => {
                Some("create the VM with `memory.shared = true` in its spec".to_owned())
            }
            Self::BackEnd {
                source: BackEndError::Passed { .. },
                ..
            } => Some("add the device with the program `kiln` or an SDK".to_owned()),
            Self::BackEnd {
                source: BackEndError::Connect(_),
                ..
            } => Some("start the back end before the VM".to_owned()),
            Self::Memory(MemoryError::Lost { cause }) if is_of_server(cause) => Some(
                "check the log of the memory server, and restore the VM again".to_owned(),
            ),
            Self::Pmem {
                path,
                source: PmemError::PartialUnit { .. },
                ..
            } => Some(format!(
                "extend the image with `truncate -s %2M {}`, or set `read_only`",
                path.display()
            )),
            Self::Memory(MemoryError::Lost { cause }) if is_of_image(cause) => {
                Some("do not truncate an image while a VM uses it".to_owned())
            }
            Self::Memory(MemoryError::Lost { .. }) => Some(
                "do not change the files of a snapshot while a VM uses them, or restore the VM \
                 with `--load eager`"
                    .to_owned(),
            ),
            Self::Memory(error) => error.fix(),
            _ => None,
        }
    }
}

/// Returns the fix for the overlay at `path` or its layers. For a temporary overlay, `path` is that
/// of its directory.
fn fix_of_overlay(path: &Path, error: &DiskError) -> Option<String> {
    let fix = match error {
        DiskError::Overlay(OverlayError::Frozen) => {
            "add the file to the `layers` of the disk, and specify a new `overlay`"
        }
        DiskError::Overlay(OverlayError::TooManyLayers) => {
            "merge the layers with `kiln disk merge --vm NAME --output FILE`, which also works \
             while the VM is running"
        }
        DiskError::Image(ImageError::DirectIo(_)) => return fix_of_direct_io(path, error),
        DiskError::Layer { path, source }
            if matches!(**source, DiskError::Image(ImageError::DirectIo(_))) =>
        {
            return fix_of_direct_io(path, source);
        }
        DiskError::OverlayExists(_) | DiskError::NoPathForOverlay => {
            "specify another `overlay` for the disk at the destination, such as with `--disk \
             disk0=overlay=new.overlay`; if the file is from an earlier migration and no VM needs \
             it, remove it"
        }
        DiskError::OverlayNotNew => {
            "specify another `overlay` or a `temporary_overlay` for the disk in `overrides`"
        }
        DiskError::Image(ImageError::Open(error)) if descriptor_in(path).is_some() => {
            fix_of_passed_overlay(error)?
        }
        DiskError::Layer { path, source } if PassedPath::parse(path).is_some() => {
            fix_of_passed_layer(source)?
        }
        _ => return None,
    };
    Some(fix.to_owned())
}

/// Returns the fix for a file that cannot bypass the page cache of the host.
fn fix_of_direct_io(path: &Path, error: &DiskError) -> Option<String> {
    let (path, error) = match error {
        DiskError::Image(error) => (path, error),
        DiskError::ReferencedFile { path, source } => (path.as_path(), &**source),
        _ => return None,
    };
    match error {
        ImageError::DirectIo(AlignmentError::NotDirect) => Some(
            "open the file with `O_DIRECT`, or set `direct_io` of the disk to `false`".to_owned(),
        ),
        ImageError::DirectIo(_) => Some(format!(
            "move {} to a file system with direct I/O, such as ext4 or XFS, or set `direct_io` of \
             the disk to `false`",
            path.display()
        )),
        ImageError::PartialBlock { block, .. } => Some(format!(
            "extend the image with `truncate -s %{block} {}`, or set `direct_io` of the disk \
             to `false`",
            path.display()
        )),
        _ => None,
    }
}

/// Returns the fix for a passed overlay, or for the passed directory of a temporary one, that this
/// process cannot open again. Other errors already describe the problem of the descriptor.
fn fix_of_passed_overlay(error: &io::Error) -> Option<&'static str> {
    match error.raw_os_error()? {
        libc::EACCES | libc::EPERM => Some(
            "Kiln opens an overlay again, so make the user of the VM process the owner of the file \
             or directory",
        ),
        libc::ENOENT => Some(
            "Kiln opens an overlay again through `/proc`; in a jail with a read-only root \
             directory, create the directory `proc` in it before the start",
        ),
        _ => None,
    }
}

/// Returns the fix for a passed layer.
fn fix_of_passed_layer(error: &DiskError) -> Option<&'static str> {
    match error {
        DiskError::Overlay(OverlayError::Freezing) => {
            Some("start a VM with the path of the layer once, which completes the interrupted fork")
        }
        DiskError::Image(ImageError::Open(error)) if error.raw_os_error() == Some(libc::EACCES) => {
            Some("make the files in the passed directory readable for the user of the VM process")
        }
        _ => None,
    }
}

/// Returns whether the memory was lost because of a memory server.
fn is_of_server(cause: &MemoryError) -> bool {
    matches!(cause, MemoryError::NotSupplied { .. })
}

/// Returns whether the lost memory was the image of a pmem device.
fn is_of_image(cause: &MemoryError) -> bool {
    matches!(cause, MemoryError::AttachedFileLost)
}

/// Returns the code of a hypervisor error.
fn of_hypervisor(error: &HypervisorError) -> ErrorCode {
    match error {
        HypervisorError::Open { source, .. } if source.kind() == ErrorKind::PermissionDenied => {
            ErrorCode::KvmNotAllowed
        }
        HypervisorError::Open { .. } => ErrorCode::NoKvm,
        HypervisorError::MissingCapability { .. } => ErrorCode::KvmTooOld,
        HypervisorError::PageSize { .. } => ErrorCode::HostPageSize,
        HypervisorError::Refused { .. }
        | HypervisorError::MemoryNotRestored { .. }
        | HypervisorError::MemoryFault { .. }
        | HypervisorError::UnreadableMemory { .. } => ErrorCode::HostExhausted,
        HypervisorError::EntryRefused { .. } | HypervisorError::NotEmulated { .. } => {
            ErrorCode::GuestStuck
        }
        _ => ErrorCode::Internal,
    }
}

/// Returns the code of a boot error.
fn of_boot(error: &BootError) -> ErrorCode {
    match error {
        BootError::ReadKernel { .. } | BootError::ReadInitramfs { .. } | BootError::Load { .. } => {
            ErrorCode::KernelNotRead
        }
        BootError::UnknownFormat
        | BootError::UnknownFirmwareFormat
        | BootError::InvalidKernel { .. }
        | BootError::UnsupportedKernel { .. }
        | BootError::UnsupportedCompression { .. } => ErrorCode::KernelNotSupported,
        BootError::ArgumentsTooLong { .. } | BootError::ZeroInArguments => {
            ErrorCode::InvalidKernelArguments
        }
        BootError::InitramfsTooLarge { .. } | BootError::Memory { .. } => {
            ErrorCode::GuestMemoryTooSmall
        }
        _ => ErrorCode::Internal,
    }
}

/// Returns the code of an image error.
fn of_image(error: &ImageError) -> ErrorCode {
    match error {
        ImageError::WrongFileType => ErrorCode::NotADisk,
        ImageError::InUse => ErrorCode::DiskInUse,
        ImageError::Empty => ErrorCode::DiskEmpty,
        ImageError::PartialBlock { .. } => ErrorCode::DiskSizeNotPossible,
        _ => ErrorCode::DiskNotOpened,
    }
}

/// Returns the code of a disk error.
pub(crate) fn of_disk(error: &DiskError) -> ErrorCode {
    match error {
        DiskError::Image(error) => of_image(error),
        DiskError::Overlay(OverlayError::Access(_)) => ErrorCode::DiskNotOpened,
        DiskError::Layer { source, .. } => of_disk(source),
        DiskError::Server(ServerError::NotGreeted | ServerError::NotADirectory) => {
            ErrorCode::InvalidValue
        }
        DiskError::Server(_) => ErrorCode::DiskNotServed,
        DiskError::Format(_) | DiskError::Conversion(ConversionError::Block(_)) => {
            ErrorCode::ImageNotUsable
        }
        DiskError::ReferencedFile { source, .. } => of_image(source),
        DiskError::ServerThread(_) => ErrorCode::HostExhausted,
        DiskError::Overlay(OverlayError::Freezing) => ErrorCode::DiskInUse,
        DiskError::Overlay(OverlayError::Shrinking | OverlayError::NoRoom { .. }) => {
            ErrorCode::DiskSizeNotPossible
        }
        DiskError::OverlayNotAFile
        | DiskError::OverlayNotNew
        | DiskError::OverlayExists(_)
        | DiskError::NoPathForOverlay
        | DiskError::NotANewOverlay
        | DiskError::NotAPassedOverlay
        | DiskError::NotAPassedLayer
        | DiskError::IncompleteLayer
        | DiskError::Overlay(_) => ErrorCode::OverlayNotUsable,
        DiskError::NotShareable => ErrorCode::DeviceNotForkable,
        DiskError::KeptOnTemporary | DiskError::MergedLayerCount { .. } => ErrorCode::InvalidValue,
        DiskError::IoUring(_) => ErrorCode::NoIoUring,
        DiskError::NotWholeSectors(_)
        | DiskError::LargerImage { .. }
        | DiskError::OtherSize { .. }
        | DiskError::Grow(_) => ErrorCode::DiskSizeNotPossible,
        _ => ErrorCode::DiskNotOpened,
    }
}

#[cfg(test)]
mod tests {
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn a_file_without_direct_io_has_a_fix() {
        let direct = |error: AlignmentError| DiskError::from(ImageError::from(error));
        let disk = |source| MachineError::Disk {
            id: "disk0".to_owned(),
            path: "/image".into(),
            source,
        };
        let in_memory = disk(direct(AlignmentError::InMemory));
        assert_eq!(in_memory.code(), ErrorCode::DiskNotOpened);
        assert!(in_memory.fix().unwrap().contains("move /image to"));
        let partial = ImageError::PartialBlock {
            size: ByteSize::from_bytes(512),
            block: 4096,
        };
        let partial = disk(partial.into());
        assert_eq!(partial.code(), ErrorCode::DiskSizeNotPossible);
        let fix = partial.fix().unwrap();
        assert!(fix.contains("`truncate -s %4096 /image`"), "{fix}");
        let overlay = |source| MachineError::Overlay {
            id: "disk0".to_owned(),
            path: "/overlay".into(),
            source,
        };
        let passed = overlay(direct(AlignmentError::NotDirect));
        assert!(passed.fix().unwrap().contains("`O_DIRECT`"));
        let layer = overlay(DiskError::Layer {
            path: "/layer".into(),
            source: Box::new(direct(AlignmentError::NotSupported)),
        });
        assert!(layer.fix().unwrap().contains("move /layer to"));
    }

    #[test]
    fn an_inaccessible_passed_overlay_has_a_fix() {
        let fix = |path: &str, error: io::Error| {
            let error = MachineError::Overlay {
                id: "disk1".to_owned(),
                path: path.into(),
                source: ImageError::Open(error).into(),
            };
            error.fix()
        };
        let denied = || io::Error::from_raw_os_error(libc::EACCES);
        assert!(fix("/dev/fd/5", denied()).unwrap().contains("owner"));
        let missing = io::Error::from_raw_os_error(libc::ENOENT);
        assert!(fix("/dev/fd/5", missing).unwrap().contains("`proc`"));
        assert_eq!(fix("/overlay", denied()), None);
        // Kiln itself has found the wrong access mode.
        assert_eq!(fix("/dev/fd/5", ErrorKind::PermissionDenied.into()), None);
    }
}
