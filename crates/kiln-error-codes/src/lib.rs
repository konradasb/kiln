//! Stable error codes, with their descriptions.
//!
//! `docs/errors.md` is the only source of the descriptions. This crate embeds the page, so `kiln
//! explain` works offline and matches the online documentation. The tests check that every code has
//! a section.
//!
//! The title of a section and the comment of its variant can differ. The title is a short message
//! for users, and the comment states the exact condition for callers of the API.
#![forbid(unsafe_code)]

mod page;

use std::fmt;
use std::str::FromStr;

use serde::{Serialize, Serializer};
use thiserror::Error;

/// The URL of the page with all codes.
const PAGE_URL: &str = "https://github.com/konradasb/kiln/blob/main/docs/errors.md";

/// The prefix of every code.
const PREFIX: &str = "KILN-E";

/// Defines the codes and the list of all codes.
macro_rules! error_codes {
    ($($(#[$documentation:meta])* $name:ident = $number:literal,)*) => {
        /// A stable error code. The meaning of a code never changes, and codes are never reused.
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[non_exhaustive]
        pub enum ErrorCode {
            $($(#[$documentation])* $name,)*
        }

        impl ErrorCode {
            /// All codes, in ascending order of their numbers.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// Returns the number.
            #[must_use]
            pub const fn number(self) -> u16 {
                match self {
                    $(Self::$name => $number,)*
                }
            }
        }
    };
}

error_codes! {
    /// The user may not open `/dev/kvm`.
    KvmNotAllowed = 101,
    /// `/dev/kvm` does not exist.
    NoKvm = 102,
    /// KVM lacks a capability.
    KvmTooOld = 103,
    /// The host has reached a limit for memory, threads or open files.
    HostExhausted = 104,
    /// The kernel refused to set up `io_uring` for a disk.
    NoIoUring = 105,
    /// The API socket cannot be created.
    ApiSocketNotMade = 106,
    /// The runtime directory of the user cannot be used.
    RuntimeDirectoryNotUsable = 107,
    /// The process of a background VM did not start.
    ProcessNotStarted = 108,
    /// The kernel of the host has pages of another size than 4 KiB.
    HostPageSize = 109,
    /// The spec has an unknown field.
    UnknownField = 201,
    /// The kernel or the initramfs does not fit in guest memory.
    GuestMemoryTooSmall = 202,
    /// The kernel arguments are too long, or contain a null byte.
    InvalidKernelArguments = 203,
    /// The spec is not valid TOML or JSON.
    InvalidSpecSyntax = 204,
    /// A spec field has an invalid value.
    InvalidValue = 205,
    /// A required spec field is missing.
    MissingField = 206,
    /// The spec file cannot be read.
    SpecNotRead = 207,
    /// The operation is not possible in the current state of the VM.
    StateNotAllowed = 301,
    /// No VM has this name.
    VmNotFound = 302,
    /// The process already has another VM.
    VmExists = 303,
    /// A name prefix matches several VMs.
    AmbiguousName = 304,
    /// A VM with this name already exists.
    NameTaken = 305,
    /// The process of a VM ended without removing the VM.
    ProcessGone = 306,
    /// The process of a VM does not respond, or sends an invalid response.
    ProcessNotAnswering = 307,
    /// The VM has no console.
    NoConsole = 308,
    /// The console has the maximum number of clients.
    ConsoleFull = 309,
    /// The VM has no balloon.
    NoBalloon = 310,
    /// The VM has no vsock device.
    NoVsock = 311,
    /// The VM was not created for hotplug.
    NotHotpluggable = 312,
    /// The VM has no device with this ID.
    DeviceNotFound = 313,
    /// The VM has another device with this ID.
    DeviceExists = 314,
    /// A debugger is attached to the VM.
    DebuggerAttached = 315,
    /// The deadline of a VM has passed.
    DeadlinePassed = 316,
    /// The file of a disk cannot be opened.
    DiskNotOpened = 401,
    /// The path of a disk is neither a regular file nor a block device.
    NotADisk = 402,
    /// Another process uses a disk.
    DiskInUse = 403,
    /// The tap device does not exist.
    NoTap = 404,
    /// Another process uses a tap device.
    TapInUse = 405,
    /// The process lacks the permission to use a tap device.
    TapNotAllowed = 406,
    /// The vsock socket cannot be created.
    VsockSocketNotMade = 407,
    /// The kernel or the initramfs cannot be read.
    KernelNotRead = 408,
    /// The format of the kernel is not supported.
    KernelNotSupported = 409,
    /// The console output file cannot be opened.
    ConsoleNotOpened = 410,
    /// A network for the VM cannot be created.
    NetworkNotMade = 411,
    /// A disk has no content.
    DiskEmpty = 412,
    /// The overlay of a disk is invalid, or belongs to another disk.
    OverlayNotUsable = 413,
    /// A disk of a running VM cannot be changed to the requested size.
    DiskSizeNotPossible = 414,
    /// A userspace network for the VM cannot be created.
    UserNetworkNotMade = 415,
    /// The spec names a file descriptor that was not passed.
    DescriptorNotPassed = 416,
    /// The host lacks a CPU feature of the CPU profile.
    CpuProfileNotMet = 417,
    /// A host directory cannot be shared with the guest.
    ShareNotServed = 418,
    /// KVM on the host does not offer nested virtualization.
    NestedVirtualizationNotOffered = 419,
    /// The host does not offer vhost-net to the VM.
    VhostNotOffered = 420,
    /// The back end of a vhost-user device cannot be reached, or does not support the device.
    BackEndNotUsable = 421,
    /// The size of a writable image of a pmem device is not a multiple of 2 MiB.
    ImageSizeNotSupported = 422,
    /// The disk server does not provide the image of a disk.
    DiskNotServed = 423,
    /// The file for the crash dump after a panic cannot be used.
    PanicDumpNotOpened = 424,
    /// The image of a disk is invalid in its format, or needs an unsupported feature.
    ImageNotUsable = 425,
    /// The host has no PCI device at an address.
    HostDeviceNotFound = 426,
    /// The host still uses a PCI device, or has no IOMMU for it.
    HostDeviceNotReady = 427,
    /// A PCI device of the host cannot be passed through.
    HostDeviceNotUsable = 428,
    /// The process may not lock the guest memory for PCI devices.
    LockedMemoryLimit = 429,
    /// The guest memory exceeds the physical addresses of the guest.
    AddressesTooShort = 430,
    /// The directory for the snapshot after a panic cannot be used.
    PanicSnapshotNotOpened = 431,
    /// A saved VM cannot be restored on this host, or at all.
    StateNotRestorable = 501,
    /// A snapshot of the VM is being written.
    SnapshotInProgress = 502,
    /// A snapshot cannot be written to its files.
    SnapshotNotWritten = 503,
    /// The VM ended while its snapshot was written.
    SnapshotInterrupted = 504,
    /// A snapshot file cannot be read, or is not a snapshot file.
    SnapshotNotRead = 505,
    /// A snapshot is incomplete, or was modified.
    SnapshotDamaged = 506,
    /// This version of Kiln does not support the snapshot format.
    SnapshotFormatNotSupported = 507,
    /// The memory server of a VM did not provide its memory.
    MemoryNotServed = 508,
    /// The changes since the parent of an incremental snapshot are unknown.
    ChangesUnknown = 509,
    /// The parent of a snapshot is missing.
    SnapshotParentMissing = 510,
    /// The VM was not created as forkable.
    NotForkable = 511,
    /// The VM has a device that its clones cannot share.
    DeviceNotForkable = 512,
    /// A disk cannot be included in a snapshot, or must be included.
    DiskNotSaveable = 513,
    /// The working set of a restored VM is unknown.
    WorkingSetUnknown = 514,
    /// A VM cannot be restored directly from this snapshot stream.
    StreamNotRestorable = 515,
    /// An operation needs state or memory writes that only a vhost-user back end or a PCI device of
    /// the host knows.
    HiddenByBackEnd = 516,
    /// The image of a pmem device can no longer be read.
    ImageLost = 517,
    /// The connection between the hosts of a migration ended early.
    MigrationInterrupted = 518,
    /// The other side of a migration does not support this kind of migration.
    MigrationNotSupported = 519,
    /// The destination of a migration cannot run the VM.
    MigrationRefused = 520,
    /// The guest writes too much memory for a migration with a short pause.
    MigrationPauseTooLong = 521,
    /// The connection ended during the handover of a VM, so the VM may run on the destination.
    MigrationOutcomeUnknown = 522,
    /// The request is not valid HTTP, or its content is malformed.
    MalformedRequest = 701,
    /// The API has no such path.
    NoSuchPath = 702,
    /// The path does not support the method.
    MethodNotAllowed = 703,
    /// The request is too large.
    RequestTooLarge = 704,
    /// The path requires an HTTP upgrade.
    UpgradeRequired = 705,
    /// Creating a jail requires root.
    JailNeedsRoot = 801,
    /// The directory cannot be used as a jail root.
    JailRootNotUsable = 802,
    /// The control group cannot be created, configured or joined.
    JailControlGroupNotUsable = 803,
    /// The process cannot enter a namespace.
    JailNamespaceNotEntered = 804,
    /// The process cannot drop its privileges.
    JailRightsNotDropped = 805,
    /// A vCPU cannot continue.
    GuestStuck = 901,
    /// A vCPU shut down after an unhandled fault (triple fault).
    GuestShutDown = 902,
    /// A device does not complete an operation.
    DeviceStuck = 903,
    /// The guest agent does not respond.
    AgentNotReached = 904,
    /// The guest agent cannot carry out the request.
    AgentRefused = 905,
    /// Files could not be read or written on the host.
    FilesNotCopied = 906,
    /// The guest kernel panicked.
    GuestPanicked = 907,
    /// The guest has not released a device in time.
    DeviceNotReleased = 908,
    /// The guest agent is too old for the request.
    AgentTooOld = 909,
    /// The guest sent more data than permitted.
    GuestDataTooLarge = 910,
    /// The program of a container image could not start, or its guest failed.
    ProgramNotStarted = 911,
    /// Kiln cannot listen on an address.
    AddressNotUsable = 1001,
    /// A certificate or key cannot be used.
    CertificateNotUsable = 1002,
    /// The host of a remote VM cannot be reached, or cannot run `kiln` over SSH.
    HostNotReached = 1003,
    /// The operation works only on the host of the VM.
    NotPossibleRemotely = 1004,
    /// The server of a remote VM refused the access token or the certificate of the client.
    AccessDenied = 1005,
    /// The user has not added a host with this name.
    HostNotFound = 1006,
    /// The list of hosts cannot be read or written.
    HostListNotUsable = 1007,
    /// The store has no such container image.
    ContainerImageNotFound = 1101,
    /// A container image is invalid, or Kiln does not support it.
    ContainerImageNotUsable = 1102,
    /// The store for container images cannot be read or written.
    ImageStoreNotUsable = 1103,
    /// A VM uses the disk of a container image.
    ContainerImageInUse = 1104,
    /// The kernel or the guest agent for VMs from container images is not installed.
    BootFilesNotFound = 1105,
    /// A container image does not support the architecture of the host.
    ContainerImagePlatform = 1106,
    /// A registry has sent content with a wrong digest.
    RegistryContentWrong = 1107,
    /// A registry denies access to a container image.
    RegistryAccessDenied = 1108,
    /// A registry accepts no more requests from the user for now.
    RegistryRateLimit = 1109,
    /// A registry cannot be reached.
    RegistryNotReachable = 1110,
    /// A registry has failed, or does not follow the protocol.
    RegistryResponse = 1111,
    /// A bug in Kiln.
    Internal = 9901,
}

impl ErrorCode {
    /// Returns a short description of the error.
    #[must_use]
    pub fn title(self) -> &'static str {
        page::section(self).title
    }

    /// Returns the causes of the error and how to fix it, in Markdown.
    #[must_use]
    pub fn explanation(self) -> &'static str {
        page::section(self).explanation
    }

    /// Returns the URL of the documentation.
    #[must_use]
    pub fn url(self) -> String {
        format!("{PAGE_URL}#{}", self.to_string().to_lowercase())
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{PREFIX}{:04}", self.number())
    }
}

/// Serializes a code in its text form, such as `KILN-E0101`.
impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Error while parsing an error code.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{text:?} is not an error code: expected a code such as KILN-E0101")]
pub struct UnknownErrorCode {
    /// The invalid text.
    text: String,
}

/// Parsing is not case-sensitive, and the prefix is optional.
impl FromStr for ErrorCode {
    type Err = UnknownErrorCode;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let upper = text.to_ascii_uppercase();
        let digits = upper.strip_prefix("KILN-").unwrap_or(&upper);
        let digits = digits.strip_prefix('E').unwrap_or(digits);
        let is_number = digits.len() == 4 && digits.bytes().all(|byte| byte.is_ascii_digit());
        let number = digits.parse().ok().filter(|_| is_number);
        Self::ALL
            .iter()
            .copied()
            .find(|code| Some(code.number()) == number)
            .ok_or_else(|| UnknownErrorCode {
                text: text.to_owned(),
            })
    }
}

#[cfg(test)]
mod tests;
