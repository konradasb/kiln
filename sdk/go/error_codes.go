package kiln

// ErrorCode is the stable code of an error of Kiln. The meaning of a code never
// changes. The type implements error, for use with [errors.Is].
type ErrorCode string

// Error returns the code.
func (c ErrorCode) Error() string {
	return string(c)
}

// The error codes that this version of the package knows. The file
// docs/errors.md in the repository of Kiln and the command "kiln explain"
// describe the causes and the fix of each.
const (
	// ErrKVMNotAllowed: the user may not open `/dev/kvm`.
	ErrKVMNotAllowed ErrorCode = "KILN-E0101"

	// ErrNoKVM: `/dev/kvm` does not exist.
	ErrNoKVM ErrorCode = "KILN-E0102"

	// ErrKVMTooOld: KVM lacks a capability.
	ErrKVMTooOld ErrorCode = "KILN-E0103"

	// ErrHostExhausted: the host has reached a limit for memory, threads or open
	// files.
	ErrHostExhausted ErrorCode = "KILN-E0104"

	// ErrNoIOUring: the kernel refused to set up `io_uring` for a disk.
	ErrNoIOUring ErrorCode = "KILN-E0105"

	// ErrAPISocketNotMade: the API socket cannot be created.
	ErrAPISocketNotMade ErrorCode = "KILN-E0106"

	// ErrRuntimeDirectoryNotUsable: the runtime directory of the user cannot be
	// used.
	ErrRuntimeDirectoryNotUsable ErrorCode = "KILN-E0107"

	// ErrProcessNotStarted: the process of a background VM did not start.
	ErrProcessNotStarted ErrorCode = "KILN-E0108"
	// ErrHostPageSize: the kernel of the host has pages of another size than 4
	// KiB.
	ErrHostPageSize ErrorCode = "KILN-E0109"

	// ErrUnknownField: the spec has an unknown field.
	ErrUnknownField ErrorCode = "KILN-E0201"

	// ErrGuestMemoryTooSmall: the kernel or the initramfs does not fit in guest
	// memory.
	ErrGuestMemoryTooSmall ErrorCode = "KILN-E0202"

	// ErrInvalidKernelArguments: the kernel arguments are too long, or contain a
	// null byte.
	ErrInvalidKernelArguments ErrorCode = "KILN-E0203"

	// ErrInvalidSpecSyntax: the spec is not valid TOML or JSON.
	ErrInvalidSpecSyntax ErrorCode = "KILN-E0204"

	// ErrInvalidValue: a spec field has an invalid value.
	ErrInvalidValue ErrorCode = "KILN-E0205"

	// ErrMissingField: a required spec field is missing.
	ErrMissingField ErrorCode = "KILN-E0206"

	// ErrSpecNotRead: the spec file cannot be read.
	ErrSpecNotRead ErrorCode = "KILN-E0207"

	// ErrStateNotAllowed: the operation is not possible in the current state of
	// the VM.
	ErrStateNotAllowed ErrorCode = "KILN-E0301"

	// ErrVMNotFound: no VM has this name.
	ErrVMNotFound ErrorCode = "KILN-E0302"

	// ErrVMExists: the process already has another VM.
	ErrVMExists ErrorCode = "KILN-E0303"

	// ErrAmbiguousName: a name prefix matches several VMs.
	ErrAmbiguousName ErrorCode = "KILN-E0304"

	// ErrNameTaken: a VM with this name already exists.
	ErrNameTaken ErrorCode = "KILN-E0305"

	// ErrProcessGone: the process of a VM ended without removing the VM.
	ErrProcessGone ErrorCode = "KILN-E0306"

	// ErrProcessNotAnswering: the process of a VM does not respond, or sends an
	// invalid response.
	ErrProcessNotAnswering ErrorCode = "KILN-E0307"

	// ErrNoConsole: the VM has no console.
	ErrNoConsole ErrorCode = "KILN-E0308"

	// ErrConsoleFull: the console has the maximum number of clients.
	ErrConsoleFull ErrorCode = "KILN-E0309"

	// ErrNoBalloon: the VM has no balloon.
	ErrNoBalloon ErrorCode = "KILN-E0310"

	// ErrNoVsock: the VM has no vsock device.
	ErrNoVsock ErrorCode = "KILN-E0311"

	// ErrNotHotpluggable: the VM was not created for hotplug.
	ErrNotHotpluggable ErrorCode = "KILN-E0312"

	// ErrDeviceNotFound: the VM has no device with this ID.
	ErrDeviceNotFound ErrorCode = "KILN-E0313"

	// ErrDeviceExists: the VM has another device with this ID.
	ErrDeviceExists ErrorCode = "KILN-E0314"

	// ErrDebuggerAttached: a debugger is attached to the VM.
	ErrDebuggerAttached ErrorCode = "KILN-E0315"

	// ErrDeadlinePassed: the deadline of a VM has passed.
	ErrDeadlinePassed ErrorCode = "KILN-E0316"

	// ErrDiskNotOpened: the file of a disk cannot be opened.
	ErrDiskNotOpened ErrorCode = "KILN-E0401"

	// ErrNotADisk: the path of a disk is neither a regular file nor a block
	// device.
	ErrNotADisk ErrorCode = "KILN-E0402"

	// ErrDiskInUse: another process uses a disk.
	ErrDiskInUse ErrorCode = "KILN-E0403"

	// ErrNoTap: the tap device does not exist.
	ErrNoTap ErrorCode = "KILN-E0404"

	// ErrTapInUse: another process uses a tap device.
	ErrTapInUse ErrorCode = "KILN-E0405"

	// ErrTapNotAllowed: the process lacks the permission to use a tap device.
	ErrTapNotAllowed ErrorCode = "KILN-E0406"

	// ErrVsockSocketNotMade: the vsock socket cannot be created.
	ErrVsockSocketNotMade ErrorCode = "KILN-E0407"

	// ErrKernelNotRead: the kernel or the initramfs cannot be read.
	ErrKernelNotRead ErrorCode = "KILN-E0408"

	// ErrKernelNotSupported: the format of the kernel is not supported.
	ErrKernelNotSupported ErrorCode = "KILN-E0409"

	// ErrConsoleNotOpened: the console output file cannot be opened.
	ErrConsoleNotOpened ErrorCode = "KILN-E0410"

	// ErrNetworkNotMade: a network for the VM cannot be created.
	ErrNetworkNotMade ErrorCode = "KILN-E0411"

	// ErrDiskEmpty: a disk has no content.
	ErrDiskEmpty ErrorCode = "KILN-E0412"

	// ErrOverlayNotUsable: the overlay of a disk is invalid, or belongs to another
	// disk.
	ErrOverlayNotUsable ErrorCode = "KILN-E0413"

	// ErrDiskSizeNotPossible: a disk of a running VM cannot be changed to the
	// requested size.
	ErrDiskSizeNotPossible ErrorCode = "KILN-E0414"

	// ErrUserNetworkNotMade: a userspace network for the VM cannot be created.
	ErrUserNetworkNotMade ErrorCode = "KILN-E0415"

	// ErrDescriptorNotPassed: the spec names a file descriptor that was not
	// passed.
	ErrDescriptorNotPassed ErrorCode = "KILN-E0416"

	// ErrCPUProfileNotMet: the host lacks a CPU feature of the CPU profile.
	ErrCPUProfileNotMet ErrorCode = "KILN-E0417"
	// ErrShareNotServed: a host directory cannot be shared with the guest.
	ErrShareNotServed ErrorCode = "KILN-E0418"
	// ErrNestedVirtualizationNotOffered: KVM on the host does not offer nested
	// virtualization.
	ErrNestedVirtualizationNotOffered ErrorCode = "KILN-E0419"
	// ErrVhostNotOffered: the host does not offer vhost-net to the VM.
	ErrVhostNotOffered ErrorCode = "KILN-E0420"
	// ErrBackEndNotUsable: the back end of a vhost-user device cannot be reached,
	// or does not support the device.
	ErrBackEndNotUsable ErrorCode = "KILN-E0421"
	// ErrImageSizeNotSupported: the size of a writable image of a pmem device is
	// not a multiple of 2 MiB.
	ErrImageSizeNotSupported ErrorCode = "KILN-E0422"
	// ErrDiskNotServed: the disk server does not provide the image of a disk.
	ErrDiskNotServed ErrorCode = "KILN-E0423"

	// ErrPanicDumpNotOpened: the file for the crash dump after a panic cannot be
	// used.
	ErrPanicDumpNotOpened ErrorCode = "KILN-E0424"

	// ErrImageNotUsable: the image of a disk is invalid in its format, or needs an
	// unsupported feature.
	ErrImageNotUsable ErrorCode = "KILN-E0425"

	// ErrHostDeviceNotFound: the host has no PCI device at an address.
	ErrHostDeviceNotFound ErrorCode = "KILN-E0426"

	// ErrHostDeviceNotReady: the host still uses a PCI device, or has no IOMMU for
	// it.
	ErrHostDeviceNotReady ErrorCode = "KILN-E0427"

	// ErrHostDeviceNotUsable: a PCI device of the host cannot be passed through.
	ErrHostDeviceNotUsable ErrorCode = "KILN-E0428"

	// ErrLockedMemoryLimit: the process may not lock the guest memory for PCI
	// devices.
	ErrLockedMemoryLimit ErrorCode = "KILN-E0429"

	// ErrAddressesTooShort: the guest memory exceeds the physical addresses of the
	// guest.
	ErrAddressesTooShort ErrorCode = "KILN-E0430"

	// ErrPanicSnapshotNotOpened: the directory for the snapshot after a panic
	// cannot be used.
	ErrPanicSnapshotNotOpened ErrorCode = "KILN-E0431"

	// ErrStateNotRestorable: a saved VM cannot be restored on this host, or at
	// all.
	ErrStateNotRestorable ErrorCode = "KILN-E0501"

	// ErrSnapshotInProgress: a snapshot of the VM is being written.
	ErrSnapshotInProgress ErrorCode = "KILN-E0502"

	// ErrSnapshotNotWritten: a snapshot cannot be written to its files.
	ErrSnapshotNotWritten ErrorCode = "KILN-E0503"

	// ErrSnapshotInterrupted: the VM ended while its snapshot was written.
	ErrSnapshotInterrupted ErrorCode = "KILN-E0504"

	// ErrSnapshotNotRead: a snapshot file cannot be read, or is not a snapshot
	// file.
	ErrSnapshotNotRead ErrorCode = "KILN-E0505"

	// ErrSnapshotDamaged: a snapshot is incomplete, or was modified.
	ErrSnapshotDamaged ErrorCode = "KILN-E0506"

	// ErrSnapshotFormatNotSupported: this version of Kiln does not support the
	// snapshot format.
	ErrSnapshotFormatNotSupported ErrorCode = "KILN-E0507"

	// ErrMemoryNotServed: the memory server of a VM did not provide its memory.
	ErrMemoryNotServed ErrorCode = "KILN-E0508"

	// ErrChangesUnknown: the changes since the parent of an incremental snapshot
	// are unknown.
	ErrChangesUnknown ErrorCode = "KILN-E0509"

	// ErrSnapshotParentMissing: the parent of a snapshot is missing.
	ErrSnapshotParentMissing ErrorCode = "KILN-E0510"

	// ErrNotForkable: the VM was not created as forkable.
	ErrNotForkable ErrorCode = "KILN-E0511"

	// ErrDeviceNotForkable: the VM has a device that its clones cannot share.
	ErrDeviceNotForkable ErrorCode = "KILN-E0512"

	// ErrDiskNotSaveable: a disk cannot be included in a snapshot, or must be
	// included.
	ErrDiskNotSaveable ErrorCode = "KILN-E0513"

	// ErrWorkingSetUnknown: the working set of a restored VM is unknown.
	ErrWorkingSetUnknown ErrorCode = "KILN-E0514"

	// ErrStreamNotRestorable: a VM cannot be restored directly from this snapshot
	// stream.
	ErrStreamNotRestorable ErrorCode = "KILN-E0515"

	// ErrHiddenByBackEnd: an operation needs state or memory writes that only a
	// vhost-user back end or a PCI device of the host knows.
	ErrHiddenByBackEnd ErrorCode = "KILN-E0516"

	// ErrImageLost: the image of a pmem device can no longer be read.
	ErrImageLost ErrorCode = "KILN-E0517"

	// ErrMigrationInterrupted: the connection between the hosts of a migration
	// ended early.
	ErrMigrationInterrupted ErrorCode = "KILN-E0518"

	// ErrMigrationNotSupported: the other side of a migration does not support
	// this kind of migration.
	ErrMigrationNotSupported ErrorCode = "KILN-E0519"

	// ErrMigrationRefused: the destination of a migration cannot run the VM.
	ErrMigrationRefused ErrorCode = "KILN-E0520"

	// ErrMigrationPauseTooLong: the guest writes too much memory for a migration
	// with a short pause.
	ErrMigrationPauseTooLong ErrorCode = "KILN-E0521"

	// ErrMigrationOutcomeUnknown: the connection ended during the handover of a
	// VM, so the VM may run on the destination.
	ErrMigrationOutcomeUnknown ErrorCode = "KILN-E0522"

	// ErrMalformedRequest: the request is not valid HTTP, or its content is
	// malformed.
	ErrMalformedRequest ErrorCode = "KILN-E0701"

	// ErrNoSuchPath: the API has no such path.
	ErrNoSuchPath ErrorCode = "KILN-E0702"

	// ErrMethodNotAllowed: the path does not support the method.
	ErrMethodNotAllowed ErrorCode = "KILN-E0703"

	// ErrRequestTooLarge: the request is too large.
	ErrRequestTooLarge ErrorCode = "KILN-E0704"

	// ErrUpgradeRequired: the path requires an HTTP upgrade.
	ErrUpgradeRequired ErrorCode = "KILN-E0705"

	// ErrJailNeedsRoot: creating a jail requires root.
	ErrJailNeedsRoot ErrorCode = "KILN-E0801"

	// ErrJailRootNotUsable: the directory cannot be used as a jail root.
	ErrJailRootNotUsable ErrorCode = "KILN-E0802"

	// ErrJailControlGroupNotUsable: the control group cannot be created,
	// configured or joined.
	ErrJailControlGroupNotUsable ErrorCode = "KILN-E0803"

	// ErrJailNamespaceNotEntered: the process cannot enter a namespace.
	ErrJailNamespaceNotEntered ErrorCode = "KILN-E0804"

	// ErrJailRightsNotDropped: the process cannot drop its privileges.
	ErrJailRightsNotDropped ErrorCode = "KILN-E0805"

	// ErrGuestStuck: a vCPU cannot continue.
	ErrGuestStuck ErrorCode = "KILN-E0901"

	// ErrGuestShutDown: a vCPU shut down after an unhandled fault (triple fault).
	ErrGuestShutDown ErrorCode = "KILN-E0902"

	// ErrDeviceStuck: a device does not complete an operation.
	ErrDeviceStuck ErrorCode = "KILN-E0903"

	// ErrAgentNotReached: the guest agent does not respond.
	ErrAgentNotReached ErrorCode = "KILN-E0904"

	// ErrAgentRefused: the guest agent cannot carry out the request.
	ErrAgentRefused ErrorCode = "KILN-E0905"

	// ErrFilesNotCopied: files could not be read or written on the host.
	ErrFilesNotCopied ErrorCode = "KILN-E0906"

	// ErrGuestPanicked: the guest kernel panicked.
	ErrGuestPanicked ErrorCode = "KILN-E0907"

	// ErrDeviceNotReleased: the guest has not released a device in time.
	ErrDeviceNotReleased ErrorCode = "KILN-E0908"

	// ErrAgentTooOld: the guest agent is too old for the request.
	ErrAgentTooOld ErrorCode = "KILN-E0909"

	// ErrGuestDataTooLarge: the guest sent more data than permitted. The limits are
	// [WithMaxCopySize] and [Cmd.MaxOutput].
	ErrGuestDataTooLarge ErrorCode = "KILN-E0910"

	// ErrProgramNotStarted: the program of a container image could not start, or its
	// guest failed.
	ErrProgramNotStarted ErrorCode = "KILN-E0911"

	// ErrAddressNotUsable: Kiln cannot listen on an address.
	ErrAddressNotUsable ErrorCode = "KILN-E1001"

	// ErrCertificateNotUsable: a certificate or key cannot be used.
	ErrCertificateNotUsable ErrorCode = "KILN-E1002"

	// ErrHostNotReached: the host of a remote VM cannot be reached, or cannot run
	// kiln over SSH.
	ErrHostNotReached ErrorCode = "KILN-E1003"

	// ErrNotPossibleRemotely: the operation works only on the host of the VM.
	ErrNotPossibleRemotely ErrorCode = "KILN-E1004"

	// ErrAccessDenied: the server of a remote VM refused the access token or the
	// certificate of the client.
	ErrAccessDenied ErrorCode = "KILN-E1005"

	// ErrHostNotFound: the user has not added a host with this name.
	ErrHostNotFound ErrorCode = "KILN-E1006"

	// ErrHostListNotUsable: the list of hosts cannot be read or written.
	ErrHostListNotUsable ErrorCode = "KILN-E1007"

	// ErrContainerImageNotFound: the store has no such container image.
	ErrContainerImageNotFound ErrorCode = "KILN-E1101"

	// ErrContainerImageNotUsable: a container image is invalid, or Kiln does not
	// support it.
	ErrContainerImageNotUsable ErrorCode = "KILN-E1102"

	// ErrImageStoreNotUsable: the store for container images cannot be read or
	// written.
	ErrImageStoreNotUsable ErrorCode = "KILN-E1103"

	// ErrContainerImageInUse: a VM uses the disk of a container image.
	ErrContainerImageInUse ErrorCode = "KILN-E1104"

	// ErrBootFilesNotFound: the kernel or the guest agent for VMs from container
	// images is not installed.
	ErrBootFilesNotFound ErrorCode = "KILN-E1105"

	// ErrContainerImagePlatform: the container image is for another architecture.
	ErrContainerImagePlatform ErrorCode = "KILN-E1106"

	// ErrRegistryContentWrong: a registry has sent content with a wrong digest.
	ErrRegistryContentWrong ErrorCode = "KILN-E1107"

	// ErrRegistryAccessDenied: a registry denies access to the container image.
	ErrRegistryAccessDenied ErrorCode = "KILN-E1108"

	// ErrRegistryRateLimit: a registry accepts no more requests for now.
	ErrRegistryRateLimit ErrorCode = "KILN-E1109"

	// ErrRegistryNotReachable: there is no connection to a registry.
	ErrRegistryNotReachable ErrorCode = "KILN-E1110"

	// ErrRegistryResponse: a registry has sent an unexpected response.
	ErrRegistryResponse ErrorCode = "KILN-E1111"

	// ErrInternal: a bug in Kiln.
	ErrInternal ErrorCode = "KILN-E9901"
)
