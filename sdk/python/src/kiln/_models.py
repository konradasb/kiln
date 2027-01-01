"""The documents of Kiln's API, and its error codes.

Written by ``generate.py`` from ``docs/openapi.json``. Do not edit.
"""

from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

from ._words import Word


class ErrorCode(Word):
    """The codes of what can go wrong. A code never changes its meaning."""

    KVM_NOT_ALLOWED = "KILN-E0101"
    """The user may not open ``/dev/kvm``."""

    NO_KVM = "KILN-E0102"
    """``/dev/kvm`` does not exist."""

    KVM_TOO_OLD = "KILN-E0103"
    """KVM lacks a capability."""

    HOST_EXHAUSTED = "KILN-E0104"
    """The host has reached a limit for memory, threads or open files."""

    NO_IO_URING = "KILN-E0105"
    """The kernel refused to set up ``io_uring`` for a disk."""

    API_SOCKET_NOT_MADE = "KILN-E0106"
    """The API socket cannot be created."""

    RUNTIME_DIRECTORY_NOT_USABLE = "KILN-E0107"
    """The runtime directory of the user cannot be used."""

    PROCESS_NOT_STARTED = "KILN-E0108"
    """The process of a background VM did not start."""

    HOST_PAGE_SIZE = "KILN-E0109"
    """The kernel of the host has pages of another size than 4 KiB."""

    UNKNOWN_FIELD = "KILN-E0201"
    """The spec has an unknown field."""

    GUEST_MEMORY_TOO_SMALL = "KILN-E0202"
    """The kernel or the initramfs does not fit in guest memory."""

    INVALID_KERNEL_ARGUMENTS = "KILN-E0203"
    """The kernel arguments are too long, or contain a null byte."""

    INVALID_SPEC_SYNTAX = "KILN-E0204"
    """The spec is not valid TOML or JSON."""

    INVALID_VALUE = "KILN-E0205"
    """A spec field has an invalid value."""

    MISSING_FIELD = "KILN-E0206"
    """A required spec field is missing."""

    SPEC_NOT_READ = "KILN-E0207"
    """The spec file cannot be read."""

    STATE_NOT_ALLOWED = "KILN-E0301"
    """The operation is not possible in the current state of the VM."""

    VM_NOT_FOUND = "KILN-E0302"
    """No VM has this name."""

    VM_EXISTS = "KILN-E0303"
    """The process already has another VM."""

    AMBIGUOUS_NAME = "KILN-E0304"
    """A name prefix matches several VMs."""

    NAME_TAKEN = "KILN-E0305"
    """A VM with this name already exists."""

    PROCESS_GONE = "KILN-E0306"
    """The process of a VM ended without removing the VM."""

    PROCESS_NOT_ANSWERING = "KILN-E0307"
    """The process of a VM does not respond, or sends an invalid response."""

    NO_CONSOLE = "KILN-E0308"
    """The VM has no console."""

    CONSOLE_FULL = "KILN-E0309"
    """The console has the maximum number of clients."""

    NO_BALLOON = "KILN-E0310"
    """The VM has no balloon."""

    NO_VSOCK = "KILN-E0311"
    """The VM has no vsock device."""

    NOT_HOTPLUGGABLE = "KILN-E0312"
    """The VM was not created for hotplug."""

    DEVICE_NOT_FOUND = "KILN-E0313"
    """The VM has no device with this ID."""

    DEVICE_EXISTS = "KILN-E0314"
    """The VM has another device with this ID."""

    DEBUGGER_ATTACHED = "KILN-E0315"
    """A debugger is attached to the VM."""

    DEADLINE_PASSED = "KILN-E0316"
    """The deadline of a VM has passed."""

    DISK_NOT_OPENED = "KILN-E0401"
    """The file of a disk cannot be opened."""

    NOT_A_DISK = "KILN-E0402"
    """The path of a disk is neither a regular file nor a block device."""

    DISK_IN_USE = "KILN-E0403"
    """Another process uses a disk."""

    NO_TAP = "KILN-E0404"
    """The tap device does not exist."""

    TAP_IN_USE = "KILN-E0405"
    """Another process uses a tap device."""

    TAP_NOT_ALLOWED = "KILN-E0406"
    """The process lacks the permission to use a tap device."""

    VSOCK_SOCKET_NOT_MADE = "KILN-E0407"
    """The vsock socket cannot be created."""

    KERNEL_NOT_READ = "KILN-E0408"
    """The kernel or the initramfs cannot be read."""

    KERNEL_NOT_SUPPORTED = "KILN-E0409"
    """The format of the kernel is not supported."""

    CONSOLE_NOT_OPENED = "KILN-E0410"
    """The console output file cannot be opened."""

    NETWORK_NOT_MADE = "KILN-E0411"
    """A network for the VM cannot be created."""

    DISK_EMPTY = "KILN-E0412"
    """A disk has no content."""

    OVERLAY_NOT_USABLE = "KILN-E0413"
    """The overlay of a disk is invalid, or belongs to another disk."""

    DISK_SIZE_NOT_POSSIBLE = "KILN-E0414"
    """A disk of a running VM cannot be changed to the requested size."""

    USER_NETWORK_NOT_MADE = "KILN-E0415"
    """A userspace network for the VM cannot be created."""

    DESCRIPTOR_NOT_PASSED = "KILN-E0416"
    """The spec names a file descriptor that was not passed."""

    CPU_PROFILE_NOT_MET = "KILN-E0417"
    """The host lacks a CPU feature of the CPU profile."""

    SHARE_NOT_SERVED = "KILN-E0418"
    """A host directory cannot be shared with the guest."""

    NESTED_VIRTUALIZATION_NOT_OFFERED = "KILN-E0419"
    """KVM on the host does not offer nested virtualization."""

    VHOST_NOT_OFFERED = "KILN-E0420"
    """The host does not offer vhost-net to the VM."""

    BACK_END_NOT_USABLE = "KILN-E0421"
    """The back end of a vhost-user device cannot be reached, or does not support the device."""

    IMAGE_SIZE_NOT_SUPPORTED = "KILN-E0422"
    """The size of a writable image of a pmem device is not a multiple of 2 MiB."""

    DISK_NOT_SERVED = "KILN-E0423"
    """The disk server does not provide the image of a disk."""

    PANIC_DUMP_NOT_OPENED = "KILN-E0424"
    """The file for the crash dump after a panic cannot be used."""

    IMAGE_NOT_USABLE = "KILN-E0425"
    """The image of a disk is invalid in its format, or needs an unsupported feature."""

    HOST_DEVICE_NOT_FOUND = "KILN-E0426"
    """The host has no PCI device at an address."""

    HOST_DEVICE_NOT_READY = "KILN-E0427"
    """The host still uses a PCI device, or has no IOMMU for it."""

    HOST_DEVICE_NOT_USABLE = "KILN-E0428"
    """A PCI device of the host cannot be passed through."""

    LOCKED_MEMORY_LIMIT = "KILN-E0429"
    """The process may not lock the guest memory for PCI devices."""

    ADDRESSES_TOO_SHORT = "KILN-E0430"
    """The guest memory exceeds the physical addresses of the guest."""

    PANIC_SNAPSHOT_NOT_OPENED = "KILN-E0431"
    """The directory for the snapshot after a panic cannot be used."""

    STATE_NOT_RESTORABLE = "KILN-E0501"
    """A saved VM cannot be restored on this host, or at all."""

    SNAPSHOT_IN_PROGRESS = "KILN-E0502"
    """A snapshot of the VM is being written."""

    SNAPSHOT_NOT_WRITTEN = "KILN-E0503"
    """A snapshot cannot be written to its files."""

    SNAPSHOT_INTERRUPTED = "KILN-E0504"
    """The VM ended while its snapshot was written."""

    SNAPSHOT_NOT_READ = "KILN-E0505"
    """A snapshot file cannot be read, or is not a snapshot file."""

    SNAPSHOT_DAMAGED = "KILN-E0506"
    """A snapshot is incomplete, or was modified."""

    SNAPSHOT_FORMAT_NOT_SUPPORTED = "KILN-E0507"
    """This version of Kiln does not support the snapshot format."""

    MEMORY_NOT_SERVED = "KILN-E0508"
    """The memory server of a VM did not provide its memory."""

    CHANGES_UNKNOWN = "KILN-E0509"
    """The changes since the parent of an incremental snapshot are unknown."""

    SNAPSHOT_PARENT_MISSING = "KILN-E0510"
    """The parent of a snapshot is missing."""

    NOT_FORKABLE = "KILN-E0511"
    """The VM was not created as forkable."""

    DEVICE_NOT_FORKABLE = "KILN-E0512"
    """The VM has a device that its clones cannot share."""

    DISK_NOT_SAVEABLE = "KILN-E0513"
    """A disk cannot be included in a snapshot, or must be included."""

    WORKING_SET_UNKNOWN = "KILN-E0514"
    """The working set of a restored VM is unknown."""

    STREAM_NOT_RESTORABLE = "KILN-E0515"
    """A VM cannot be restored directly from this snapshot stream."""

    HIDDEN_BY_BACK_END = "KILN-E0516"
    """An operation needs state or memory writes that only a vhost-user back end or a PCI device of
    the host knows.
    """

    IMAGE_LOST = "KILN-E0517"
    """The image of a pmem device can no longer be read."""

    MIGRATION_INTERRUPTED = "KILN-E0518"
    """The connection between the hosts of a migration ended early."""

    MIGRATION_NOT_SUPPORTED = "KILN-E0519"
    """The other side of a migration does not support this kind of migration."""

    MIGRATION_REFUSED = "KILN-E0520"
    """The destination of a migration cannot run the VM."""

    MIGRATION_PAUSE_TOO_LONG = "KILN-E0521"
    """The guest writes too much memory for a migration with a short pause."""

    MIGRATION_OUTCOME_UNKNOWN = "KILN-E0522"
    """The connection ended during the handover of a VM, so the VM may run on the destination."""

    MALFORMED_REQUEST = "KILN-E0701"
    """The request is not valid HTTP, or its content is malformed."""

    NO_SUCH_PATH = "KILN-E0702"
    """The API has no such path."""

    METHOD_NOT_ALLOWED = "KILN-E0703"
    """The path does not support the method."""

    REQUEST_TOO_LARGE = "KILN-E0704"
    """The request is too large."""

    UPGRADE_REQUIRED = "KILN-E0705"
    """The path requires an HTTP upgrade."""

    JAIL_NEEDS_ROOT = "KILN-E0801"
    """Creating a jail requires root."""

    JAIL_ROOT_NOT_USABLE = "KILN-E0802"
    """The directory cannot be used as a jail root."""

    JAIL_CONTROL_GROUP_NOT_USABLE = "KILN-E0803"
    """The control group cannot be created, configured or joined."""

    JAIL_NAMESPACE_NOT_ENTERED = "KILN-E0804"
    """The process cannot enter a namespace."""

    JAIL_RIGHTS_NOT_DROPPED = "KILN-E0805"
    """The process cannot drop its privileges."""

    GUEST_STUCK = "KILN-E0901"
    """A vCPU cannot continue."""

    GUEST_SHUT_DOWN = "KILN-E0902"
    """A vCPU shut down after an unhandled fault (triple fault)."""

    DEVICE_STUCK = "KILN-E0903"
    """A device does not complete an operation."""

    AGENT_NOT_REACHED = "KILN-E0904"
    """The guest agent does not respond."""

    AGENT_REFUSED = "KILN-E0905"
    """The guest agent cannot carry out the request."""

    FILES_NOT_COPIED = "KILN-E0906"
    """Files could not be read or written on the host."""

    GUEST_PANICKED = "KILN-E0907"
    """The guest kernel panicked."""

    DEVICE_NOT_RELEASED = "KILN-E0908"
    """The guest has not released a device in time."""

    AGENT_TOO_OLD = "KILN-E0909"
    """The guest agent is too old for the request."""

    GUEST_DATA_TOO_LARGE = "KILN-E0910"
    """The guest sent more data than permitted."""

    PROGRAM_NOT_STARTED = "KILN-E0911"
    """The program of a container image could not start, or its guest failed."""

    ADDRESS_NOT_USABLE = "KILN-E1001"
    """Kiln cannot listen on an address."""

    CERTIFICATE_NOT_USABLE = "KILN-E1002"
    """A certificate or key cannot be used."""

    HOST_NOT_REACHED = "KILN-E1003"
    """The host of a remote VM cannot be reached, or the TLS handshake failed."""

    NOT_POSSIBLE_REMOTELY = "KILN-E1004"
    """The operation works only on the host of the VM."""

    ACCESS_DENIED = "KILN-E1005"
    """The server of a remote VM refused the access token or the certificate of the client."""

    CONTAINER_IMAGE_NOT_FOUND = "KILN-E1101"
    """The store has no such container image."""

    CONTAINER_IMAGE_NOT_USABLE = "KILN-E1102"
    """A container image is invalid, or Kiln does not support it."""

    IMAGE_STORE_NOT_USABLE = "KILN-E1103"
    """The store for container images cannot be read or written."""

    CONTAINER_IMAGE_IN_USE = "KILN-E1104"
    """A VM uses the disk of a container image."""

    BOOT_FILES_NOT_FOUND = "KILN-E1105"
    """The kernel or the guest agent for VMs from container images is not installed."""

    CONTAINER_IMAGE_PLATFORM = "KILN-E1106"
    """A container image does not support the architecture of the host."""

    REGISTRY_CONTENT_WRONG = "KILN-E1107"
    """A registry has sent content with a wrong digest."""

    REGISTRY_ACCESS_DENIED = "KILN-E1108"
    """A registry denies access to a container image."""

    REGISTRY_RATE_LIMIT = "KILN-E1109"
    """A registry accepts no more requests from the user for now."""

    REGISTRY_NOT_REACHABLE = "KILN-E1110"
    """A registry cannot be reached."""

    REGISTRY_RESPONSE = "KILN-E1111"
    """A registry has failed, or does not follow the protocol."""

    INTERNAL = "KILN-E9901"
    """A bug in Kiln."""


class CpuArchitecture(Word):
    """A processor architecture."""

    X86_64 = "x86-64"
    """The 64-bit architecture of Intel and AMD."""

    AARCH64 = "aarch64"
    """The 64-bit architecture of Arm."""


class CpuLevel(Word):
    """A microarchitecture level of x86-64."""

    X86_64_V2 = "x86-64-v2"
    """SSE4.2 and POPCNT: processors since about 2009."""

    X86_64_V3 = "x86-64-v3"
    """AVX2, BMI and FMA: Intel since Haswell, AMD since Zen."""

    X86_64_V4 = "x86-64-v4"
    """AVX-512: Intel servers since Skylake, AMD since Zen 4."""


class CpuVendor(Word):
    """A processor vendor."""

    INTEL = "intel"
    """Intel, and vendors whose processors use the same feature flags."""

    AMD = "amd"
    """AMD, and Hygon, whose processors are based on AMD's."""


class DeadlineAction(Word):
    """What happens to a VM whose deadline passes.

    In both cases, the VM cannot run again until a client extends or removes the deadline.
    """

    PAUSE = "pause"
    """The VM is paused."""

    STOP = "stop"
    """The VM is killed."""


class DiskFormat(Word):
    """The image format of a disk."""

    RAW = "raw"
    """The content of the disk, byte for byte."""

    QCOW2 = "qcow2"
    """The format of QEMU, in version 2 or 3."""

    VHD = "vhd"
    """The format of Virtual PC, older versions of Hyper-V, and Azure."""

    VHDX = "vhdx"
    """The format of Hyper-V."""

    VMDK = "vmdk"
    """The format of ``VMware``."""


class EventType(Word):
    """What happened to a VM."""

    CREATED = "created"
    """The VM was created."""

    STARTED = "started"
    """The VM started."""

    PAUSED = "paused"
    """The VM was paused."""

    RESUMED = "resumed"
    """The VM resumed."""

    MEMORY_RESTORED = "memory-restored"
    """All memory of the restored VM is present.

    The VM no longer needs the memory server or the memory files of the snapshots.
    """

    MEMORY_RESIZED = "memory-resized"
    """The guest has reached the requested memory size.

    This event is sent once for each request, except for one that was superseded by a later request.
    A guest loses its hotplugged memory in a reboot, so the event is sent again when the guest has
    the memory again.
    """

    VCPUS_RESIZED = "vcpus-resized"
    """The guest has the requested number of vCPUs.

    This event is sent once for each request, except for one that was superseded by a later request.
    """

    SNAPSHOT_PROGRESS = "snapshot-progress"
    """A part of a snapshot was written.

    This event is sent at most twenty times for each snapshot, and never for one that completes
    within 100 ms.
    """

    DISK_ADDED = "disk-added"
    """A disk was added to the running VM."""

    DISK_REMOVED = "disk-removed"
    """The guest has released a disk, and the VM no longer has it."""

    NETWORK_ADDED = "network-added"
    """A network card was added to the running VM."""

    NETWORK_REMOVED = "network-removed"
    """The guest has released a network card, and the VM no longer has it."""

    SHARE_ADDED = "share-added"
    """A shared directory was added to the running VM."""

    SHARE_REMOVED = "share-removed"
    """The guest has released a shared directory, and the VM no longer has it."""

    VHOST_USER_ADDED = "vhost-user-added"
    """A vhost-user device was added to the running VM."""

    VHOST_USER_REMOVED = "vhost-user-removed"
    """The guest has released a vhost-user device, and the VM no longer has it."""

    PMEM_ADDED = "pmem-added"
    """A pmem device was added to the running VM."""

    PMEM_REMOVED = "pmem-removed"
    """The guest has released a pmem device, and the VM no longer has it."""

    HOST_DEVICE_ADDED = "host-device-added"
    """A PCI device of the host was added to the running VM."""

    HOST_DEVICE_REMOVED = "host-device-removed"
    """The guest has released a PCI device of the host, and the host can use it again."""

    SHUTDOWN_REQUESTED = "shutdown-requested"
    """The guest was asked to shut down."""

    PANICKED = "panicked"
    """The guest kernel panicked.

    The VM continues to run, unless ``lifecycle.on_panic`` is ``stop``.
    """

    REBOOTED = "rebooted"
    """The guest rebooted, and the VM continues to run."""

    DEADLINE_PASSED = "deadline-passed"
    """The deadline of the VM passed.

    A VM that was running is now paused or stopped, which the next event reports.
    """

    STOPPED = "stopped"
    """The VM stopped."""

    MISSED = "missed"
    """Earlier events, up to this one, are no longer available."""


class HugePages(Word):
    """The pages of the host that contain guest memory."""

    TRANSPARENT = "transparent"
    """Huge pages of 2 MiB if the host has free ones, and otherwise pages of 4 KiB."""

    OFF = "off"
    """Pages of 4 KiB. An idle guest needs less memory of the host, but every guest is slower."""

    RESERVED_2MIB = "reserved-2MiB"
    """Pages of 2 MiB that the administrator has reserved (``vm.nr_hugepages``).

    The host sets all memory of the VM aside until the VM is removed.
    """

    RESERVED_1GIB = "reserved-1GiB"
    """Like ``reserved-2MiB``, with pages of 1 GiB."""


class MemoryLoad(Word):
    """When the memory of a snapshot is read."""

    LAZY = "lazy"
    """Each page is read when the guest first accesses it, so the guest runs at once.

    The snapshot must not change while the VM exists.
    """

    EAGER = "eager"
    """All memory is read before the guest runs. The snapshot can then be removed."""


class MemorySource(Word):
    """Where the memory of a snapshot is read from."""

    FILE = "file"
    """The file ``memory`` in the directories of the snapshot and its parents."""

    SERVER = "server"
    """A program that implements the memory server protocol.

    The snapshot directory then needs only the file ``state``.
    """


class MemoryState(Word):
    """Whether all memory of the guest is present."""

    RESIDENT = "resident"
    """All memory is present, and the VM does not depend on a snapshot."""

    MAPPED = "mapped"
    """All memory is present, but pages that the guest has not written to are mapped from the
    snapshot files, which must not change.
    """

    RESTORING = "restoring"
    """Some memory has not been loaded yet from the snapshot files or the memory server."""


class NetworkBackend(Word):
    """The host side of a network card."""

    TAP = "tap"
    """An existing tap device."""

    AUTOMATIC = "automatic"
    """A network that Kiln creates, and removes with the VM.

    The guest can reach whatever the host can, but no other VM in such a network. Only the host can
    reach the guest.
    """

    USER = "user"
    """A userspace network stack, ``passt``, or ``gvproxy`` on macOS.

    Kiln starts it, and it ends with the VM. On Linux, it can also already run at ``socket``. It
    requires no privileges. The host reaches only the published ``ports`` of the guest.
    """


class OnDiskTimeout(Word):
    """The action if a read exceeds the timeout of a disk server."""

    FAIL = "fail"
    """The read fails with an I/O error. Many file systems become read-only in this case."""

    STOP = "stop"
    """The VM stops. The guest never sees an error."""


class OnPanic(Word):
    """The reaction to a panic of the guest kernel."""

    CONTINUE = "continue"
    """The guest continues.

    Its kernel can save a crash dump, and then reboots or halts. The VM of a halted guest keeps
    running.
    """

    STOP = "stop"
    """The VM stops at once."""


class OnReboot(Word):
    """The reaction to a reboot of the guest."""

    STOP = "stop"
    """The VM stops. By default, a kernel panic also causes a reboot."""

    RESTART = "restart"
    """The VM continues to run, and the guest boots again."""


class OnStop(Word):
    """What the process of a VM does after the VM has stopped, for any reason."""

    EXIT = "exit"
    """The process exits. Its exit code and last message give the reason."""

    STAY = "stay"
    """The process continues to serve the API, which gives the reason, until the VM is deleted."""


class SavedClock(Word):
    """The clocks of a guest after a restore."""

    CATCH_UP = "catch-up"
    """The time since the snapshot has passed, as if the guest had been paused.

    The wall clock is correct, and due timers expire at once. On aarch64, at most 10 seconds pass,
    and the wall clock is behind by the rest.
    """

    CONTINUE = "continue"
    """No time has passed.

    Timers have the same time left as before, and the wall clock is behind until something in the
    guest sets it.
    """


class SerialOutput(Word):
    """The destination of a serial port's output."""

    TERMINAL = "terminal"
    """The standard output of Kiln. Its standard input is the input of the serial port."""

    FILE = "file"
    """A file."""

    FIFO = "fifo"
    """A FIFO, which is created if it does not exist.

    The guest never waits for a reader: the oldest unread output is dropped.
    """

    NONE = "none"
    """No destination."""


class StopReason(Word):
    """Why a VM stopped."""

    POWERED_OFF = "powered-off"
    """The guest powered off."""

    REBOOTED = "rebooted"
    """The guest rebooted."""

    CRASHED = "crashed"
    """The guest crashed."""

    KILLED = "killed"
    """A client or a signal killed the VM."""

    FAILED = "failed"
    """Kiln or the host failed."""

    MIGRATED = "migrated"
    """The VM was migrated to another process, which continues to run it."""

    DEADLINE = "deadline"
    """The deadline of the VM passed, and its action is ``stop``."""


class VhostUserType(Word):
    """The type of a virtio device that another process implements."""

    BLOCK = "block"
    """A disk, such as one of SPDK or ``qemu-storage-daemon``."""

    NETWORK = "network"
    """A network card, such as one of ``passt``, DPDK or Open vSwitch."""

    FILE_SYSTEM = "file-system"
    """A file system, such as one of ``virtiofsd``."""

    SCSI = "scsi"
    """A SCSI host bus adapter."""

    ENTROPY = "entropy"
    """An entropy source."""

    CONSOLE = "console"
    """A console."""

    SOUND = "sound"
    """A sound card."""

    I2C = "i2c"
    """An I2C adapter."""

    GPIO = "gpio"
    """A GPIO controller."""


class VmState(Word):
    """The state of a VM."""

    CREATED = "created"
    """The VM has not run yet."""

    RUNNING = "running"
    """The VM is running."""

    PAUSED = "paused"
    """The VM is paused and can be resumed."""

    STOPPED = "stopped"
    """The VM has stopped."""


@dataclass(kw_only=True, slots=True)
class LayerServerSpec:
    """A disk server that provides layers on demand."""

    on_timeout: OnDiskTimeout = OnDiskTimeout.FAIL
    """The action if a read exceeds the timeout."""

    socket: str
    """The path of the Unix socket of the disk server."""

    timeout_ms: int | None = None
    """How long a read of the guest waits for the server, in milliseconds.

    The same limit applies to the connection for each layer before the guest runs. The default is
    60000.
    """


@dataclass(kw_only=True, slots=True)
class RateLimitSpec:
    """A rate limit for a device or a group of devices. Requests over the limit wait."""

    bandwidth: str | None = None
    """The number of bytes per second. The default is unlimited."""

    bandwidth_burst: str | None = None
    """The number of bytes allowed at once after a period below the limit.

    The default is the amount for 100 ms.
    """

    operations: int | None = None
    """The number of disk requests or network frames per second, of any size.

    The default is unlimited.
    """

    operations_burst: int | None = None
    """The number of operations allowed at once after a period below the limit.

    The default is the amount for 100 ms.
    """


@dataclass(kw_only=True, slots=True)
class DiskServerSpec:
    """An image that a disk server fetches on demand."""

    image: str
    """The name of the image. Only the server interprets it."""

    on_timeout: OnDiskTimeout = OnDiskTimeout.FAIL
    """The action if a read exceeds the timeout."""

    timeout_ms: int | None = None
    """How long a read of the guest waits for the server, in milliseconds.

    The same limit applies to the first connection to the server. The default is 60000.
    """


@dataclass(kw_only=True, slots=True)
class DiskSpec:
    """A disk."""

    direct_io: bool | None = None
    """Whether the disk bypasses the page cache of the host, for its image, its overlay and its
    layers.

    The memory use of the host is then predictable, but repeated reads reach the storage. The file
    systems must support direct I/O, which a tmpfs does not. Not available with a disk server. The
    size of an image that the guest writes to must be a multiple of the block size of the storage,
    at most 4096 bytes.
    """

    format: DiskFormat = DiskFormat.RAW
    """The image format.

    Kiln never guesses the format from the contents. The guest cannot write to an image that is not
    ``raw``, so the disk requires an overlay or ``read_only``.
    """

    id: str | None = None
    """The ID of the disk. The default is ``disk0`` for the first disk."""

    layer_server: LayerServerSpec | None = None
    """The disk server for the layers whose path begins with that of its socket.

    It provides the file of each layer on demand while the guest runs.
    """

    layers: list[str] = field(default_factory=list)
    """Read-only overlays between the disk and ``overlay``, the lowest first, which were frozen when
    the VM was forked.

    Any number of VMs can share them. Layers from temporary overlays have no path and are not
    listed. ``/dev/fd/N/NAME`` is a file in an open directory that the client sends with the
    request. With ``layer_server``, ``SOCKET/IMAGE`` is an image of this server.
    """

    overlay: str | None = None
    """The path of a file that receives all writes of the guest, while the disk remains unmodified.

    VMs with separate overlays can share a disk. A missing or empty file is a new overlay.
    """

    path: str
    """The path of the image or block device.

    With ``server``, the path of the Unix socket of the disk server.
    """

    queues: int | None = None
    """The number of queues for requests.

    With several queues, the vCPUs of the guest send requests in parallel, and the threads of
    ``io.workers`` serve them. Linux uses at most one for each vCPU. All queues share the rate
    limits.
    """

    rate_limit: RateLimitSpec | None = None
    """The rate limit of the disk. A flush counts as one operation without bytes."""

    rate_limit_group: str | None = None
    """The name of the entry of ``rate_limits`` that the disk shares with other devices.

    That limit applies in addition to ``rate_limit``.
    """

    read_only: bool = False
    """Whether the disk is read-only for the guest."""

    referenced_files: list[str] = field(default_factory=list)
    """All further files of an image that is not ``raw``, such as the backing files of a ``qcow2``
    image.

    Kiln opens no file that only the image names. A name in the image selects the file in this list
    with the same file name, in any directory.
    """

    server: DiskServerSpec | None = None
    """The settings of a disk server, a program that fetches the image on demand while the guest
    runs.

    The guest cannot write to the image, so the disk requires an overlay or ``read_only``.
    """

    size: str | None = None
    """The minimum size of a disk with an overlay, which can be larger than its image.

    The part beyond the end of the image initially contains zeros. The default is the size of the
    image. If the overlay already has a larger disk, for example after a resize, that size applies.
    """

    temporary_overlay: str | None = None
    """The directory for an unnamed overlay that is discarded with the VM, in place of ``overlay``.

    Flushes are free, because the data does not outlive the VM.
    """


@dataclass(kw_only=True, slots=True)
class PassedFile:
    """A file sent with the request, by ``SCM_RIGHTS`` on the Unix socket."""

    fd: int
    """The index of the file among those sent, starting at 0."""


@dataclass(kw_only=True, slots=True)
class OverlayFiles:
    """The open files of an overlay. An empty file is a new overlay."""

    readable: PassedFile
    """The same file, opened separately and read-only."""

    writable: PassedFile
    """The overlay file, open for reading and writing."""


@dataclass(kw_only=True, slots=True)
class AddDisk:
    """A request to add a disk to a running VM."""

    disk: DiskSpec
    """The disk.

    All paths must be absolute, and ``layers`` must be empty. The ``id`` is the one in the path of
    the request.
    """

    image: PassedFile
    """The image or block device, open for reading.

    If the guest writes to the disk itself, the file is also open for writing.

    If the disk has a ``server``, this is a connection to the server instead: a non-blocking Unix
    socket of type ``SOCK_SEQPACKET``, over which the client has sent ``hello``. The answer of the
    server must have arrived, and the client must not have read it.
    """

    overlay: OverlayFiles | None = None
    """The overlay, if the disk has an ``overlay`` or a ``temporary_overlay``."""

    server_directory: PassedFile | None = None
    """The directory of the socket, if the disk has a ``server``.

    It can be open with ``O_PATH``. Kiln uses it to connect again after a restart of the server.
    """


@dataclass(kw_only=True, slots=True)
class HostDeviceSpec:
    """A PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a
    network card or a virtual function of one.

    The device must be bound to ``vfio-pci``, and belongs to the VM as long as the VM exists.
    """

    address: str
    """The PCI address on the host, such as ``0000:01:00.0``. ``lspci -D`` lists the addresses."""

    id: str | None = None
    """The ID of the device. The default is ``host0`` for the first device."""


@dataclass(kw_only=True, slots=True)
class AddHostDevice:
    """A request to add a PCI device of the host to a running VM.

    VFIO has two interfaces. With the newer one, ``device`` is the file of the device in
    ``/dev/vfio/devices``, and ``memory`` is ``/dev/iommu``. With the older one, ``device`` is the
    file of the IOMMU group in ``/dev/vfio``, ``memory`` is ``/dev/vfio/vfio``, and ``group`` is the
    number of the group.
    """

    device: PassedFile
    """The file of the device or of its IOMMU group, open for reading and writing."""

    group: int | None = None
    """The number of the IOMMU group, with the older interface."""

    host_device: HostDeviceSpec
    """The device. The ``id`` is the one in the path of the request."""

    memory: PassedFile
    """The file for the memory that the device can access, open for reading and writing."""


@dataclass(kw_only=True, slots=True)
class NetworkSpec:
    """A network card."""

    backend: NetworkBackend = NetworkBackend.TAP
    """The host side of the card."""

    id: str | None = None
    """The ID of the card. The default is ``net0`` for the first card."""

    mac: str | None = None
    """The MAC address of the card. The default is a generated address."""

    ports: list[str] = field(default_factory=list)
    """The ports of the host that forward to the guest, if the backend is ``user``.

    ``8080:80`` forwards port 8080 of the host's loopback address to port 80 of the guest.
    ``0.0.0.0:8080:80`` accepts connections on every IPv4 address of the host, and on macOS also on
    every IPv6 address. ``udp:5353:53`` forwards UDP. Not available together with ``socket``,
    because the program at the socket publishes the ports.
    """

    queues: int | None = None
    """The number of queue pairs, each with a queue for either direction.

    With several pairs, the vCPUs of the guest send and receive in parallel, and the threads of
    ``io.workers`` serve them. Linux uses at most one for each vCPU. Not available for the backend
    ``user``, and a device of the backend ``tap`` must have the flag ``multi_queue``. All pairs
    share the rate limits.
    """

    rate_limit_group: str | None = None
    """The name of the entry of ``rate_limits`` that the card shares with other devices, for both
    directions together.

    That limit applies in addition to those of the card.
    """

    reach: list[str] | None = None
    """The destinations that the guest may reach.

    Not available for the backend ``tap``. An empty list allows none, and without a list the guest
    can reach everything. ``internet`` allows all addresses outside private networks, ``dns`` the
    name server that Kiln gives to the guest, which ``internet`` includes. ``github.com`` and
    ``*.github.com`` allow the public addresses of a domain name and of its subdomains, and looking
    them up. Any other entry is an address or a network, such as ``10.0.0.0/8``. A protocol and
    ports can restrict an entry, as in ``tcp:10.0.0.5:5432``. The guest can always answer the host.
    The list can be changed while the VM runs.
    """

    receive_rate_limit: RateLimitSpec | None = None
    """The rate limit for frames to the guest. The host drops frames if too many are waiting."""

    send_rate_limit: RateLimitSpec | None = None
    """The rate limit for frames from the guest. Frames over the limit wait in the guest's queue."""

    socket: str | None = None
    """The Unix socket of a running ``passt`` or of another program with the same protocol, if the
    backend is ``user``.

    Kiln connects to it once for each start of the VM. The default is a new ``passt`` process, which
    Kiln starts. A socket requires Linux.
    """

    tap: str | None = None
    """The name of the tap device, if the backend is ``tap``."""

    vhost: bool = False
    """Whether the host kernel serves the queues, with vhost-net.

    Round trips then take less time, and the guest sends faster over TCP, but transfers fewer small
    packets per second. Requires ``/dev/vhost-net`` and the backend ``tap``. Not available together
    with rate limits for the card, ``metadata`` or ``memory.max``.
    """


@dataclass(kw_only=True, slots=True)
class AddNetwork:
    """A request to add a network card to a running VM."""

    address: str | None = None
    """The address at which the host reaches the guest, if the backend is ``automatic``."""

    device: PassedFile
    """An open tap device with a 12-byte header before each frame.

    If the backend is ``user``, this is a stream socket connected to passt, where the length of each
    frame precedes it as a 32-bit big-endian number.
    """

    mtu: int
    """The MTU of the network in bytes."""

    network: NetworkSpec
    """The network card. The ``id`` is the one in the path of the request."""

    other_queues: list[PassedFile] = field(default_factory=list)
    """The files of the other queues of the tap device, if the card has several ``queues``."""

    rules: PassedFile | None = None
    """A file that the VM keeps open for as long as it has the card, if the backend is
    ``automatic``: the netlink socket that owns the host's packet filter rules.
    """

    vhost: list[PassedFile] = field(default_factory=list)
    """Open files of ``/dev/vhost-net``, one for each of the ``queues``, if the card has ``vhost``.

    No other process may use them, and the client must close them after the request.
    """


@dataclass(kw_only=True, slots=True)
class PmemSpec:
    """An image file or block device that the guest accesses as persistent memory, without a copy in
    its own page cache if it mounts the file system with ``dax``.
    """

    id: str | None = None
    """The ID of the device. The default is ``pmem0`` for the first device."""

    path: str
    """The path of the raw image or block device.

    If it is writable, its size must be a multiple of 2 MiB.
    """

    rate_limit: RateLimitSpec | None = None
    """The rate limit for syncs of the image: only ``operations`` and ``operations_burst``.

    Reads and writes cannot be limited, because the guest accesses the memory directly.
    """

    read_only: bool = False
    """Whether the guest can only read.

    Any number of VMs can then use the same image, and share its pages in the memory of the host. A
    writable image belongs to one VM.
    """


@dataclass(kw_only=True, slots=True)
class AddPmem:
    """A request to add a pmem device to a running VM."""

    image: PassedFile
    """The image, open for reading and writing, or only for reading if the device is read-only."""

    pmem: PmemSpec
    """The pmem device.

    The ``path`` must be absolute, and the ``id`` is the one in the path of the request.
    """


@dataclass(kw_only=True, slots=True)
class ShareSpec:
    """A host directory that the guest can mount over virtio-fs."""

    extended_attributes: bool = False
    """Whether the guest can use extended attributes, for example for file capabilities or an
    overlay file system.

    The guest then sends more requests, which makes writes to many small files slower.
    """

    path: str
    """The directory on the host. Forks and restored VMs share the same directory, not a copy."""

    read_only: bool = False
    """Whether the guest can only read the files."""

    tag: str | None = None
    """The name by which the guest mounts the directory, as in ``mount -t virtiofs share0 /mnt``: at
    most 36 letters, digits, ``-``, ``_`` and ``.``.

    The default is ``share0`` for the first share.
    """


@dataclass(kw_only=True, slots=True)
class AddShare:
    """A request to add a shared directory to a running VM."""

    directory: PassedFile
    """The directory, open with ``O_RDONLY``.

    If the guest may write to it, the directory is also open with ``O_APPEND``, and otherwise
    without. The flag has no other effect on a directory. The process that serves the directory
    derives the access of the guest from it.
    """

    share: ShareSpec
    """The shared directory.

    The ``path`` must be absolute, and the ``tag`` is the one in the path of the request.
    """


@dataclass(kw_only=True, slots=True)
class VhostUserSpec:
    """A virtio device that another process implements, the back end.

    Kiln connects to it over the vhost-user protocol. The back end has access to the whole memory of
    the guest.
    """

    id: str | None = None
    """The ID of the device. The default is ``vhost0`` for the first device."""

    mac: str | None = None
    """The MAC address of a device of the type ``network``. The default is a generated address."""

    queue_size: int | None = None
    """The maximum number of descriptors in each queue: a power of two from 16 to 1024."""

    queues: int | None = None
    """The number of queues, including those that are not for requests.

    The default is the minimum for the type. Only ``block``, ``network``, ``file-system`` and
    ``scsi`` support more. A ``network`` device has two queues for each queue pair. Its control
    queue, which Kiln serves, is not included.
    """

    socket: str
    """The path of the Unix socket on which the back end listens.

    The back end must be running before the VM is created or the device is added, and can be
    restarted while the VM runs.
    """

    type: VhostUserType
    """The device type."""


@dataclass(kw_only=True, slots=True)
class AddVhostUser:
    """A request to add a vhost-user device to a running VM."""

    connection: PassedFile
    """A non-blocking connection to the ``socket``, over which the client has sent nothing."""

    directory: PassedFile
    """The directory of the ``socket``, open with ``O_PATH``.

    Kiln uses it to connect again after a restart of the back end.
    """

    vhost_user: VhostUserSpec
    """The vhost-user device.

    The ``socket`` must be absolute, and the ``id`` is the one in the path of the request.
    """


@dataclass(kw_only=True, slots=True)
class BalloonOverrides:
    """Changed settings of the balloon."""

    size: str | None = None
    """The new target size of the balloon."""


@dataclass(kw_only=True, slots=True)
class BalloonSpec:
    """The memory balloon of a VM.

    The host reclaims the memory that the guest puts into the balloon or reports as free.
    """

    deflate_on_oom: bool = True
    """Whether the guest takes memory back from the balloon before its kernel kills a process for
    lack of memory.
    """

    free_page_reporting: bool = True
    """Whether the guest continuously reports free memory to the host.

    The guest can use that memory again at any time.
    """

    size: str = "0B"
    """The target size of the balloon, a multiple of 4KiB.

    The guest cannot use this memory, except through ``deflate_on_oom``. The size can be changed
    while the VM runs.
    """


@dataclass(kw_only=True, slots=True)
class GuestMemoryUse:
    """Memory statistics reported by the guest.

    The guest is not trusted, and may omit any of them.
    """

    available: str | None = None
    """Memory that programs can still obtain without swapping."""

    file_caches: str | None = None
    """Memory that caches file contents and can be reclaimed."""

    free: str | None = None
    """Unused memory."""

    major_faults: int | None = None
    """The number of page faults since boot that waited for a disk."""

    minor_faults: int | None = None
    """The number of all other page faults since boot."""

    out_of_memory_kills: int | None = None
    """The number of processes that the guest kernel has killed for lack of memory since boot."""

    swapped_in: str | None = None
    """The amount of data read from swap space since boot."""

    swapped_out: str | None = None
    """The amount of data written to swap space since boot."""

    total: str | None = None
    """The memory usable by the guest, without what its kernel reserves at boot.

    Linux includes the balloon only if ``deflate_on_oom`` is set.
    """


@dataclass(kw_only=True, slots=True)
class BalloonStatus:
    """The state of a VM's balloon."""

    actual_size: str
    """The size that the guest has reported."""

    guest: GuestMemoryUse | None = None
    """The guest's memory statistics.

    Absent if the guest is not running or has not answered in time.
    """

    size: str
    """The target size, as in the spec."""


@dataclass(kw_only=True, slots=True)
class BootOverrides:
    """Changed paths of the boot images, which are used when the VM starts again."""

    firmware: str | None = None
    """The path of the UEFI firmware."""

    initramfs: str | None = None
    """The path of the initramfs."""

    kernel: str | None = None
    """The path of the kernel."""


@dataclass(kw_only=True, slots=True)
class BootSpec:
    """The boot images and the kernel command line."""

    arguments: str | None = None
    """The kernel command line.

    By default, Kiln generates it from the devices of the VM, and appends the one in a unified
    kernel image.
    """

    extra_arguments: str | None = None
    """Arguments that are appended to the kernel command line."""

    firmware: str | None = None
    """UEFI firmware to start instead of a kernel: ``CLOUDHV.fd`` of EDK2, or
    ``rust-hypervisor-firmware``.

    It starts the boot loader of the first bootable disk, which selects the kernel and its
    arguments. Only for x86-64.
    """

    initramfs: str | None = None
    """The initial RAM filesystem. It replaces the one in a unified kernel image."""

    kernel: str | None = None
    """The kernel: an ELF file such as ``vmlinux``, or a ``bzImage``.

    On aarch64, a file in the format ``Image``, which can be compressed. On both, also a unified
    kernel image. Required without ``firmware``.
    """


@dataclass(kw_only=True, slots=True)
class CpuSignature:
    """A processor model, in the numbers that ``lscpu`` shows."""

    family: int
    """The family."""

    model: int
    """The model within the family."""

    stepping: int
    """The revision of the model."""


@dataclass(kw_only=True, slots=True)
class CpuProfile:
    """The CPU that the guest sees, so that the guest can move between hosts with different
    processors.

    With ``level`` or ``features``, the guest gets exactly these features. Without either, it gets
    the features of the host.
    """

    address_bits: int | None = None
    """The width of physical addresses in bits. The default is that of the host."""

    architecture: CpuArchitecture | None = None
    """The architecture of the hosts. The default is x86-64."""

    features: list[str] = field(default_factory=list)
    """Additional features, by their names in Linux, such as ``aes``.

    The host must support all of them.
    """

    level: CpuLevel | None = None
    """The microarchitecture level of x86-64, together with the mitigations that the host offers."""

    midr: str | None = None
    """The required model of the host's processor, for aarch64: the value of ``MIDR_EL1`` in
    hexadecimal notation, such as ``0x413fd0c1``.

    The default is any model.
    """

    signature: CpuSignature | None = None
    """The processor model that the guest sees, for x86-64.

    The default is that of the host. Kernels choose mitigations by the model.
    """

    vendor: CpuVendor | None = None
    """The required vendor of the host's processor, for x86-64. The default is any vendor."""

    without: list[str] = field(default_factory=list)
    """Features to hide from the guest, together with all features that depend on them."""


@dataclass(kw_only=True, slots=True)
class CpuSpec:
    """The vCPUs of a VM."""

    count: int = 1
    """The number of vCPUs. With a ``max``, the number can be changed while the VM runs."""

    hyper_v: bool = False
    """Whether the guest has the Hyper-V interface of KVM.

    Windows requires it for an efficient clock, and for not failing when the VM was paused. Linux
    guests do not need it. Only for x86-64.
    """

    max: int | None = None
    """The maximum number of vCPUs while the VM runs.

    By default, the number is fixed. Each possible vCPU needs a thread and some memory of the host,
    even if the guest cannot use it.
    """

    nested_virtualization: bool = False
    """Whether the guest can run VMs itself.

    This exposes more of the host's kernel to the guest. Only for x86-64.
    """

    performance_counters: bool = False
    """Whether the guest can use hardware performance counters. They make some boots slower."""

    profile: CpuProfile | None = None
    """The CPU features of the guest, for guests that move between hosts with different processors.

    The default is all features of the host.
    """


@dataclass(kw_only=True, slots=True)
class CpuUpdate:
    """Changes to the vCPUs of a VM."""

    count: int | None = None
    """The new number of vCPUs, from 1 up to ``max`` in the spec.

    The guest can use additional vCPUs at once, and releases vCPUs asynchronously.
    """


@dataclass(kw_only=True, slots=True)
class StreamedDump:
    """A crash dump that is written to a pipe or a socket, or sent as the response."""

    fd: int | None = None
    """The position of the open file among those sent with the request.

    The first is 0. It is a pipe, a stream socket or a regular file. Without this, the response is
    the dump, which also works over a network. An interrupted dump is shorter than the segments in
    its header.
    """


@dataclass(kw_only=True, slots=True)
class CreateDump:
    """A request to write a crash dump: an ELF core file with the memory of the guest and the
    registers of its vCPUs, for debuggers such as ``crash`` and ``drgn``.
    """

    file: PassedFile | None = None
    """An empty regular file for the dump. The guest runs while most of its memory is copied."""

    stream: StreamedDump | None = None
    """Writes the dump sequentially. The VM is paused until all of it is written."""


@dataclass(kw_only=True, slots=True)
class NewOverlay:
    """A new overlay, which receives all further writes of the guest.

    Either ``overlay`` or ``temporary_overlay`` is set, as in the spec of a disk.
    """

    overlay: str | None = None
    """The absolute path of the overlay."""

    readable: PassedFile
    """The same file, opened separately and read-only."""

    temporary_overlay: str | None = None
    """The absolute path of the directory on whose file system the unnamed overlay is."""

    writable: PassedFile
    """The empty overlay file, open for reading and writing."""


@dataclass(kw_only=True, slots=True)
class NewNetwork:
    """The network of a child's network card.

    The guest keeps its addresses, so this must be a different network from that of the parent.
    """

    address: str | None = None
    """The address at which the host reaches the guest."""

    device: PassedFile
    """An open tap device with a 12-byte header before each frame.

    If the backend of the parent's card is ``user`` and ``tap`` is absent, this is a stream socket
    connected to passt, where the length of each frame precedes it as a 32-bit big-endian number.
    """

    mtu: int
    """The MTU of the network in bytes, which must be that of the parent's network."""

    other_queues: list[PassedFile] = field(default_factory=list)
    """The files of the other queues of the tap device, if the parent's card has several ``queues``.
    """

    ports: list[str] = field(default_factory=list)
    """The ports of the host that passt forwards to the guest."""

    rules: PassedFile | None = None
    """A file that the child keeps open for as long as it has the network, such as the netlink
    socket that owns the host's packet filter rules.
    """

    tap: str | None = None
    """The name of the tap device, if the VM can open the device again when it restarts.

    Without this, the network is treated like one that Kiln created, and uses the same addresses.
    """

    vhost: list[PassedFile] = field(default_factory=list)
    """Open files of ``/dev/vhost-net``, one for each of the ``queues``, if the card of the parent
    has ``vhost``.

    No other process may use them, and the client must close them after the request. Without them,
    Kiln serves the card of the child itself, and its ``vhost`` is ``false``.
    """


@dataclass(kw_only=True, slots=True)
class NewVsock:
    """The vsock device of a child."""

    cid: int | None = None
    """The CID of the guest. The default is a random one."""

    listener: PassedFile
    """The listening Unix socket for connections to the guest."""

    socket: str
    """The absolute path of this socket. The creator of the socket has to remove it."""


@dataclass(kw_only=True, slots=True)
class NewChild:
    """The name and the resources of a child."""

    disks: dict[str, NewOverlay] = field(default_factory=dict)
    """The overlays of the child, keyed by disk ID: one for each disk of the parent with an overlay.
    """

    keep: str | None = None
    """How much of the newest output to keep, if the standard output is a file.

    Older output is replaced by a hole. Without this, the file keeps all output.
    """

    listener: PassedFile
    """The listening Unix socket on which the child serves its API.

    A client can connect at once, and receives a response when the child is ready. The creator of
    the socket has to remove it.
    """

    metadata: dict[str, Any] | None = None
    """The metadata document of the child. The default is that of the parent."""

    name: str
    """The name of the child."""

    networks: dict[str, NewNetwork] = field(default_factory=dict)
    """The networks of the child, keyed by the ID of the network card: one for each card of the
    parent.
    """

    stderr: PassedFile | None = None
    """The standard error of the child's process, which receives Kiln's log.

    The default is that of the parent.
    """

    stdin: PassedFile | None = None
    """The standard input of the child's process. The default is that of the parent."""

    stdout: PassedFile | None = None
    """The standard output of the child's process, which receives the console output of the guest if
    the parent has a console.

    The default is that of the parent.
    """

    vsock: NewVsock | None = None
    """The vsock device of the child, if the parent has one."""


@dataclass(kw_only=True, slots=True)
class CreateForks:
    """A request to fork a VM.

    All children continue from the same instant of the parent, with its memory and disk contents.
    """

    children: list[NewChild]
    """The children. Each is a VM in a process of its own."""

    disks: dict[str, NewOverlay] = field(default_factory=dict)
    """New overlays for the parent, keyed by disk ID: one for each disk with an overlay.

    The writes so far become a read-only layer that all of the VMs share. If the guest has written
    nothing since the last fork, the parent keeps its overlay and does not use the new one.
    """

    start: bool = False
    """Whether the children run at once.

    Otherwise they are paused. The parent resumes in either case if it was running.
    """


@dataclass(kw_only=True, slots=True)
class Incremental:
    """The parent of an incremental snapshot.

    The snapshot contains only the changes since the parent, in memory and on the disks that are in
    both. The VM needs ``memory.track_changes``.
    """

    changed_pages: PassedFile
    """The empty file that becomes ``changed-pages`` in the snapshot directory."""

    parent: str
    """The ``id`` of the VM's last snapshot or, if there is none since the restore, of the snapshot
    that the VM was restored from.
    """


@dataclass(kw_only=True, slots=True)
class StreamedSnapshot:
    """A snapshot that is written to one open file, or sent as the response.

    The VM is paused until the file or the client has accepted all of the snapshot.
    """

    disks: list[str] = field(default_factory=list)
    """The IDs of the disks in the snapshot.

    A disk with an ``overlay`` can be included, and one with a ``temporary_overlay`` must be.
    """

    fd: int | None = None
    """The position of the open file among those sent with the request.

    The first is 0. It is a pipe, a stream socket or a regular file. Without this, the response is
    the stream, which also works over a network. It is complete only if it has the ``end`` record of
    the format.
    """

    parent: str | None = None
    """The ``id`` of the parent, if the snapshot is incremental.

    The conditions are those for ``incremental.parent``.
    """


@dataclass(kw_only=True, slots=True)
class CreateSnapshot:
    """A request to create a snapshot, either as the files of a directory or as a stream.

    The client opens the files and sends them with the request.
    """

    disks: dict[str, PassedFile] = field(default_factory=dict)
    """The disks to include, keyed by disk ID, each with an empty file that becomes ``disk-ID`` in
    the snapshot directory.

    A disk with an ``overlay`` can be included, and one with a ``temporary_overlay`` must be.
    """

    incremental: Incremental | None = None
    """Makes the snapshot incremental. Without this, the snapshot is full."""

    memory: PassedFile | None = None
    """The empty file that becomes ``memory`` in the snapshot directory."""

    state: PassedFile | None = None
    """The empty file that becomes ``state`` in the snapshot directory."""

    stream: StreamedSnapshot | None = None
    """Writes the snapshot as a stream. No other field can be set together with this one."""


@dataclass(kw_only=True, slots=True)
class SavedMemory:
    """How to load the memory of a snapshot."""

    load: MemoryLoad = MemoryLoad.LAZY
    """When the memory is read."""

    socket: str | None = None
    """The absolute path of the Unix socket of the memory server, if ``source`` is ``server``.

    ``/dev/fd/N`` is an open connection to the server that the client sends with the request.
    """

    source: MemorySource = MemorySource.FILE
    """Where the memory is read from."""

    timeout_ms: int | None = None
    """How long the guest waits for a response of the memory server, in milliseconds, before the VM
    ends.

    The default is 60000.
    """


@dataclass(kw_only=True, slots=True)
class DiskOverrides:
    """The changed host side of a disk."""

    direct_io: bool | None = None
    """Whether the disk bypasses the page cache of the host.

    The files of a snapshot on a tmpfs require ``false``.
    """

    layer_server: LayerServerSpec | None = None
    """The disk server for layers, in place of the previous one.

    The layers from the previous server keep the names of their images, unless ``layers`` replaces
    them.
    """

    layers: list[str] | None = None
    """All layers below the overlay that are not part of a snapshot.

    They replace a saved layer that was passed as an open file, such as ``/dev/fd/N/NAME``.
    """

    overlay: str | None = None
    """The path of the overlay.

    If the snapshot contains the disk, this is a new overlay. Otherwise, the file must be the
    overlay of the saved VM, or a copy, with the contents from the time of the snapshot.
    """

    path: str | None = None
    """The path of the image or block device, or of the socket of the disk server.

    The size and the contents of the disk must be the same as at the time of the snapshot.
    """

    rate_limit: RateLimitSpec | None = None
    """The rate limit of the disk. An empty limit removes it."""

    rate_limit_group: str | None = None
    """The name of the entry of ``rate_limits`` that the disk shares with other devices."""

    referenced_files: list[str] | None = None
    """All further files of an image that is not ``raw``, such as backing files."""

    temporary_overlay: str | None = None
    """The directory for a new temporary overlay. The snapshot must contain the disk."""


@dataclass(kw_only=True, slots=True)
class IoOverrides:
    """Changed settings of the I/O threads."""

    workers: int | None = None
    """The number of threads that serve device queues."""


@dataclass(kw_only=True, slots=True)
class DeadlineSpec:
    """A deadline that a client must extend before it passes.

    A deadline without any field has no effect, and removes an existing one.
    """

    action: DeadlineAction | None = None
    """What happens when the deadline passes."""

    after_ms: int | None = None
    """The time until the deadline, in milliseconds.

    It counts from the creation of the VM in its process, or from the last change of the deadline,
    and includes the time during which the host is suspended.
    """


@dataclass(kw_only=True, slots=True)
class LifecycleOverrides:
    """Changed reactions to lifecycle events of a VM."""

    deadline: DeadlineSpec | None = None
    """The deadline, which counts from the creation of the new VM.

    By default, it is as long as that of the saved VM. An empty deadline removes it.
    """

    forkable: bool | None = None
    """Whether the VM can be forked while it runs."""

    on_panic: OnPanic | None = None
    """The reaction to a panic of the guest kernel."""

    on_reboot: OnReboot | None = None
    """The reaction to a reboot of the guest."""

    on_stop: OnStop | None = None
    """What the process does after the VM has stopped.

    The default is ``stay``, regardless of the saved VM.
    """

    panic_dump: str | None = None
    """The file for a crash dump when the guest kernel panics."""

    panic_snapshot: str | None = None
    """The directory for a snapshot of the VM when the guest kernel panics."""

    shutdown_timeout_ms: int | None = None
    """Time limit for a graceful shutdown, in milliseconds."""


@dataclass(kw_only=True, slots=True)
class MemoryOverrides:
    """Changed settings of guest memory."""

    huge_pages: HugePages | None = None
    """The pages of the host that contain the memory."""

    prefault: bool | None = None
    """Whether the host allocates all memory before the guest runs."""

    shared: bool | None = None
    """Whether other processes can receive the memory, so that vhost-user devices can be added while
    the VM runs.
    """

    track_changes: bool | None = None
    """Whether to track changes to memory from now on, so that snapshots can be incremental to the
    one that the VM is restored from.
    """


@dataclass(kw_only=True, slots=True)
class NetworkOverrides:
    """The changed host side of a network card."""

    backend: NetworkBackend | None = None
    """The kind of network.

    The default is ``tap`` if only ``tap`` is given, and ``user`` if only ``socket`` is given.
    """

    ports: list[str] | None = None
    """The published ports of a ``user`` network, replacing all previous ones."""

    rate_limit_group: str | None = None
    """The name of the entry of ``rate_limits`` that the card shares with other devices."""

    reach: list[str] | None = None
    """The destinations that the guest may reach."""

    receive_rate_limit: RateLimitSpec | None = None
    """The rate limit for frames to the guest. An empty limit removes it."""

    send_rate_limit: RateLimitSpec | None = None
    """The rate limit for frames from the guest. An empty limit removes it."""

    socket: str | None = None
    """The Unix socket of a running ``passt``, for the backend ``user``.

    It replaces the published ports. With ``backend = "user"`` and without a socket, Kiln starts
    ``passt``.
    """

    tap: str | None = None
    """The name of the tap device. Its MTU must be the same as before."""

    vhost: bool | None = None
    """Whether the host kernel serves the queues, with vhost-net.

    A new ``backend`` other than ``tap`` disables it.
    """


@dataclass(kw_only=True, slots=True)
class PmemOverrides:
    """The changed host side of a pmem device."""

    path: str | None = None
    """The path of the image or block device.

    Its size and contents must be the same as at the time of the snapshot.
    """

    rate_limit: RateLimitSpec | None = None
    """The rate limit for syncs of the image. An empty limit removes it."""


@dataclass(kw_only=True, slots=True)
class SerialOverrides:
    """The changed destination of a serial port's output.

    An ``output`` replaces all settings of the saved VM.
    """

    keep: str | None = None
    """How much of the newest output a file keeps."""

    output: SerialOutput | None = None
    """The destination of the guest's output."""

    path: str | None = None
    """The path of the file or FIFO."""

    rate_limit: RateLimitSpec | None = None
    """The rate limit of the guest's output."""


@dataclass(kw_only=True, slots=True)
class ShareOverrides:
    """The host side of a shared directory."""

    path: str | None = None
    """The directory on the host.

    The guest expects the files that it has open to exist here under the same names.
    """


@dataclass(kw_only=True, slots=True)
class VhostUserOverrides:
    """The host side of a vhost-user device."""

    socket: str | None = None
    """The path of the Unix socket on which the back end listens.

    The back end must provide the same device as at the time of the snapshot.
    """


@dataclass(kw_only=True, slots=True)
class VsockOverrides:
    """The changed host side of the vsock device."""

    cid: int | None = None
    """The CID of the guest. The guest is notified of the change."""

    host_ports: dict[int, str] | None = None
    """The host sockets that the guest can connect to, keyed by port, replacing all previous ones.
    """

    socket: str | None = None
    """The path of the Unix socket for connections to the guest."""


@dataclass(kw_only=True, slots=True)
class SpecOverrides:
    """Host resources that differ from those of the saved VM.

    The fields are those of the spec whose change is invisible to the guest. Devices are keyed by
    ID.
    """

    balloon: BalloonOverrides | None = None
    """The balloon."""

    boot: BootOverrides = field(default_factory=BootOverrides)
    """The boot images for when the VM starts again."""

    disks: dict[str, DiskOverrides] = field(default_factory=dict)
    """The disks, keyed by ID."""

    io: IoOverrides = field(default_factory=IoOverrides)
    """The I/O threads."""

    lifecycle: LifecycleOverrides = field(default_factory=LifecycleOverrides)
    """The reactions to lifecycle events of the VM."""

    memory: MemoryOverrides = field(default_factory=MemoryOverrides)
    """The settings of guest memory."""

    metadata: dict[str, Any] | None = None
    """The metadata document, replacing that of the saved VM."""

    name: str | None = None
    """The name of the VM."""

    networks: dict[str, NetworkOverrides] = field(default_factory=dict)
    """The network cards, keyed by ID."""

    pmem: dict[str, PmemOverrides] = field(default_factory=dict)
    """The pmem devices, keyed by ID."""

    rate_limits: dict[str, RateLimitSpec] = field(default_factory=dict)
    """Shared rate limits, keyed by name.

    They are added to those of the saved VM, or replace the ones with the same name. An empty limit
    limits nothing.
    """

    serial: SerialOverrides = field(default_factory=SerialOverrides)
    """The serial port."""

    shares: dict[str, ShareOverrides] = field(default_factory=dict)
    """The shared host directories, keyed by tag."""

    vhost_user: dict[str, VhostUserOverrides] = field(default_factory=dict)
    """The vhost-user devices, keyed by ID."""

    vsock: VsockOverrides | None = None
    """The vsock device."""


@dataclass(kw_only=True, slots=True)
class SavedVm:
    """The snapshot to restore a VM from."""

    clock: SavedClock | None = None
    """The clocks of the guest when it first runs."""

    disk_server: LayerServerSpec | None = None
    """The disk server that provides the files of the disks on demand while the guest runs.

    The directories of the snapshot and its parents then need not contain these files. The file of
    the disk ``root`` in the snapshot ``ID`` is the image ``ID/disk-root``. The images become
    ``layers`` in the spec of the VM, whose ``layer_server`` is this server.
    """

    files: dict[str, str] = field(default_factory=dict)
    """Open files in place of files of the snapshots, for example if the user of the VM process
    cannot read these.

    Each key is the absolute path of a file in ``path`` or in one of the ``parents``, such as
    ``/snapshots/web/memory``. Each value is ``/dev/fd/N``, a regular file that the client has
    opened for reading only and sends with the request. All other files of the snapshots are opened
    by their paths.
    """

    memory: SavedMemory = field(default_factory=SavedMemory)
    """How to load the memory."""

    overrides: SpecOverrides = field(default_factory=SpecOverrides)
    """Host resources that differ from those of the saved VM. All paths are absolute."""

    parents: list[str] = field(default_factory=list)
    """The absolute paths of the snapshots that an incremental snapshot builds on, up to a full one,
    in any order.

    ``/dev/fd/N`` is an open directory that the client sends with the request. Additional snapshots
    in the list are ignored.
    """

    path: str
    """The absolute path of the snapshot directory.

    It can also be the path of a regular file or a named pipe with a snapshot stream. ``/dev/fd/N``
    is an open directory or stream that the client sends with the request. A stream is read to its
    end before the VM exists, so ``memory.load`` has no effect.
    """


@dataclass(kw_only=True, slots=True)
class IoSpec:
    """Settings of the I/O threads."""

    workers: int = 1
    """The number of threads that serve device queues."""


@dataclass(kw_only=True, slots=True)
class LifecycleSpec:
    """Reactions to lifecycle events of a VM."""

    deadline: DeadlineSpec | None = None
    """The deadline at which Kiln pauses or kills the VM, unless a client extends it before.

    It holds without any client, so it also limits a VM that nobody controls any more.
    """

    forkable: bool = False
    """Whether the VM can be forked while it runs.

    The seccomp filter of a forkable VM allows more system calls, which a compromised process could
    also use.
    """

    hotplug: bool = False
    """Whether devices, such as disks and network cards, can be added and removed while the VM runs.

    The guest then has 31 hotplug slots, and the seccomp filter allows more system calls, as with
    ``forkable``.
    """

    on_panic: OnPanic = OnPanic.CONTINUE
    """The reaction to a panic of the guest kernel.

    Kiln learns of it if the kernel has a driver for the pvpanic device.
    """

    on_reboot: OnReboot = OnReboot.STOP
    """The reaction to a reboot of the guest."""

    on_stop: OnStop | None = None
    """What the process does after the VM has stopped.

    The default is ``exit`` for ``kiln run`` and ``stay`` otherwise.
    """

    panic_dump: str | None = None
    """The file for a crash dump when the guest kernel panics: an ELF core file for debuggers such
    as ``crash`` and ``drgn``.

    Kiln creates the file with the VM. It stays empty until the first panic, and always contains the
    dump of the last one. The dump contains all secrets in the memory of the guest.
    """

    panic_snapshot: str | None = None
    """The directory for a snapshot of the VM when the guest kernel panics.

    Kiln creates the files with the VM. They stay empty until the first panic, and later panics do
    not replace the snapshot. It contains the memory and all disks with an overlay, and can be
    restored like any other. It cannot be combined with ``panic_dump``.
    """

    shutdown_timeout_ms: int = 10000
    """Time limit for a graceful shutdown, in milliseconds.

    It applies when the process of the VM receives a signal such as ``SIGTERM``, and to ``kiln
    stop``. The VM is then killed.
    """


@dataclass(kw_only=True, slots=True)
class MemorySpec:
    """The memory of a VM."""

    huge_pages: HugePages | None = None
    """The pages of the host that contain the memory."""

    max: str | None = None
    """The maximum size while the VM runs.

    By default, the size is fixed. The difference from ``size`` must be a multiple of the step: 2MiB
    for a ``max`` of up to 1GiB, and more for a larger one, such as 8MiB for 4GiB. The guest needs a
    virtio-mem driver.
    """

    prefault: bool | None = None
    """Whether the host allocates all memory before the guest starts.

    By default, it allocates each page at the first use. A restore then reads all memory before the
    guest runs.
    """

    shared: bool | None = None
    """Whether other processes can receive the memory, so that vhost-user devices can be added while
    the VM runs.

    The memory of a VM with such devices in ``vhost_user`` is always shared. Shared memory has no
    transparent huge pages, and a restore reads all of it before the guest runs.
    """

    size: str = "512MiB"
    """The size at boot, a multiple of 4KiB.

    With a ``max``, the size can be changed while the VM runs, but not to less than the size at
    boot.
    """

    track_changes: bool = False
    """Whether to track changes to memory from the first snapshot or restore on, so that later
    snapshots can be incremental.

    Tracking makes the guest slower. The back ends of vhost-user devices must then be able to log
    their writes.
    """


@dataclass(kw_only=True, slots=True)
class SerialSpec:
    """The serial port of a VM."""

    keep: str | None = None
    """How much of the newest output a file keeps.

    The default is all output, except for the log of a background VM, which keeps 4 MiB.
    """

    output: SerialOutput = SerialOutput.TERMINAL
    """The destination of the guest's output."""

    path: str | None = None
    """The path of the file or FIFO, if ``output`` is ``file`` or ``fifo``."""

    rate_limit: RateLimitSpec | None = None
    """The rate limit of the guest's output, of which only ``bandwidth`` applies.

    The guest never waits: the oldest output over the limit is dropped.
    """


@dataclass(kw_only=True, slots=True)
class VsockSpec:
    """A vsock device, for connections between the guest and programs on the host."""

    cid: int = 3
    """The CID of the guest."""

    host_ports: dict[int, str] = field(default_factory=dict)
    """The host sockets that the guest can connect to, keyed by port."""

    socket: str | None = None
    """The path of the Unix socket for connections to the guest, which Kiln creates."""


@dataclass(kw_only=True, slots=True)
class VmSpec:
    """The description of a virtual machine."""

    balloon: BalloonSpec | None = None
    """The balloon, through which the guest returns memory to the host.

    Without it, the guest returns none.
    """

    boot: BootSpec = field(default_factory=BootSpec)
    """The boot images and the kernel command line."""

    cpu: CpuSpec = field(default_factory=CpuSpec)
    """The vCPUs."""

    disks: list[DiskSpec] = field(default_factory=list)
    """The disks. The first is ``/dev/vda`` in Linux."""

    host_devices: list[HostDeviceSpec] = field(default_factory=list)
    """The PCI devices of the host that the guest uses with its own drivers."""

    io: IoSpec = field(default_factory=IoSpec)
    """The I/O threads."""

    lifecycle: LifecycleSpec = field(default_factory=LifecycleSpec)
    """The reactions to lifecycle events of the VM."""

    memory: MemorySpec = field(default_factory=MemorySpec)
    """The memory."""

    metadata: dict[str, Any] | None = None
    """The document that the guest can read over HTTP at 169.254.169.254: any JSON object of at most
    64 KiB.

    It can be empty, and be set while the VM runs. Without this, Kiln serves nothing at that
    address.
    """

    name: str | None = None
    """The name of the VM: at most 63 letters, digits, ``-``, ``_`` and ``.``.

    The default is a generated name.
    """

    networks: list[NetworkSpec] = field(default_factory=list)
    """The network cards."""

    pmem: list[PmemSpec] = field(default_factory=list)
    """The images that the guest accesses as persistent memory, over virtio-pmem."""

    rate_limits: dict[str, RateLimitSpec] = field(default_factory=dict)
    """Shared rate limits, keyed by the name that devices give in ``rate_limit_group``."""

    serial: SerialSpec = field(default_factory=SerialSpec)
    """The serial port, which is the console."""

    shares: list[ShareSpec] = field(default_factory=list)
    """The shared host directories, which the guest mounts over virtio-fs."""

    vhost_user: list[VhostUserSpec] = field(default_factory=list)
    """The virtio devices that other processes implement, over the vhost-user protocol."""

    vsock: VsockSpec | None = None
    """The vsock device, for connections between the guest and programs on the host."""


@dataclass(kw_only=True, slots=True)
class CreateVm:
    """A request to create a VM, either from a spec or from a snapshot."""

    networks: dict[str, NewNetwork] = field(default_factory=dict)
    """Networks that the client has created, for example with ``kiln network create``, keyed by the
    ID of the network card.

    The cards must have the backend ``automatic``. A process without the privileges for such a
    network, as in a jail, needs one for each of these cards. In this request, ``{"fd": N}`` has the
    same meaning as the path ``/dev/fd/N``: the numbers are names, and the client sends the open
    files in ascending order of the numbers.
    """

    snapshot: SavedVm | None = None
    """The snapshot to restore the VM from."""

    spec: VmSpec | None = None
    """The spec of a new VM. All paths in it are absolute."""

    start: bool = False
    """Whether to start a new VM, or resume a restored one, at once."""


@dataclass(kw_only=True, slots=True)
class DiskUpdate:
    """Changes to a disk."""

    rate_limit: RateLimitSpec | None = None
    """The new rate limit. An empty limit removes it."""

    size: str | None = None
    """The new size, a multiple of 512 bytes.

    A disk with an overlay can only grow. Without an overlay, a smaller file is grown, if the guest
    can write to it. Any other file or block device must already have this size.
    """


@dataclass(kw_only=True, slots=True)
class Dump:
    """A completed crash dump."""

    kernel: str | None = None
    """The release of the guest's Linux kernel, such as ``6.12.63``.

    Without this, the memory has no description of a Linux kernel (``VMCOREINFO``), and debuggers
    may not recognise the dump.
    """


@dataclass(kw_only=True, slots=True)
class Problem:
    """The cause of an error, and how to fix it."""

    code: str
    """The error code, such as ``KILN-E0201``. A code never changes its meaning."""

    detail: str
    """What failed, and why."""

    fix: str | None = None
    """How to fix this instance of the error, if there is more to say than in the documentation of
    the code.
    """

    pointer: str | None = None
    """The invalid field of the request, as a JSON Pointer."""

    status: int
    """The HTTP status."""

    title: str
    """A short description of the code."""

    type: str
    """The URL of the documentation of the code."""


@dataclass(kw_only=True, slots=True)
class Stop:
    """How a VM stopped."""

    exit_code: int | None = None
    """The exit code of the program, if the VM was started from a container image and its program
    has ended.

    For a program that a signal terminated, it is 128 plus the number of the signal.
    """

    problem: Problem | None = None
    """The error, if there was one."""

    reason: StopReason
    """The reason."""


@dataclass(kw_only=True, slots=True)
class Event:
    """An event in the life of a VM."""

    id: int
    """The number of the event. Numbers increase, also across processes of the same VM."""

    time: datetime
    """The time of the event, in UTC, in the format of RFC 3339."""

    type: EventType
    """What happened."""

    size: str | None = None
    """How much memory the guest has, if it was resized, or how much memory and disks a snapshot is
    made of, if this is its progress.
    """

    count: int | None = None
    """The number of vCPUs."""

    snapshot: str | None = None
    """The ID of the snapshot."""

    written: str | None = None
    """The amount of memory and disk data that has been processed.

    The host may still have to write some of it to storage.
    """

    disk: str | None = None
    """The ID of the disk."""

    network: str | None = None
    """The ID of the network card."""

    share: str | None = None
    """The tag of the share."""

    vhost_user: str | None = None
    """The ID of the vhost-user device."""

    pmem: str | None = None
    """The ID of the pmem device."""

    host_device: str | None = None
    """The ID of the device."""

    stop: Stop | None = None
    """How the VM ended, if it has."""


@dataclass(kw_only=True, slots=True)
class HostProcess:
    """A process on the host."""

    id: int
    """The process ID."""


@dataclass(kw_only=True, slots=True)
class ForkedChild:
    """The result of creating one child."""

    name: str
    """The name of the child."""

    problem: Problem | None = None
    """The reason why the host refused to create the process, if it did."""

    process: HostProcess | None = None
    """The process of the child.

    The VM may not be ready yet. The API of the child responds as soon as it is.
    """


@dataclass(kw_only=True, slots=True)
class VmCpu:
    """The current state of a guest's vCPUs."""

    count: int
    """The number of vCPUs that the guest may use.

    It exceeds that in the spec until the guest has released the other vCPUs.
    """


@dataclass(kw_only=True, slots=True)
class VmDeadline:
    """The current state of the deadline of a VM."""

    time_left_ms: int
    """The remaining time in milliseconds.

    If it is zero, the deadline has passed, and the VM cannot run until a client extends or removes
    the deadline.
    """


@dataclass(kw_only=True, slots=True)
class VmDisk:
    """The current state of a disk."""

    size: str
    """The current size of the disk."""


@dataclass(kw_only=True, slots=True)
class VmMemory:
    """The current state of a guest's memory."""

    missing: str | None = None
    """The amount of memory that has not been loaded yet, if any."""

    size: str | None = None
    """The current memory size.

    It differs from that in the spec until the guest has completed a resize.
    """

    state: MemoryState
    """Whether all memory is present, and what the VM depends on."""


@dataclass(kw_only=True, slots=True)
class Vm:
    """A VM."""

    addresses: dict[str, str] = field(default_factory=dict)
    """The addresses at which the host reaches the guest, keyed by the ID of the network card.

    Only networks created by Kiln have one. The guest itself has a different address.
    """

    cpu: VmCpu | None = None
    """The vCPUs of the guest. Absent if the VM is stopped."""

    deadline: VmDeadline | None = None
    """The deadline of the VM, if it has one."""

    disks: dict[str, VmDisk] = field(default_factory=dict)
    """The disks, keyed by ID."""

    lost_writes: dict[str, Problem] = field(default_factory=dict)
    """The removed disks whose overlays lack writes that the guest had not flushed, because the host
    could not write them.

    Each ID has the error. A disk is no longer included after a device with its ID was added.
    """

    memory: VmMemory | None = None
    """The memory of the guest. Absent if the VM is stopped."""

    name: str
    """The name of the VM."""

    panicked: bool = False
    """Whether the guest kernel has panicked since its boot.

    A panicked guest can still run, for example to save a crash dump, or stay halted. False if the
    VM is stopped, because ``stop`` then contains the cause.
    """

    process: HostProcess
    """The process that runs the VM."""

    spec: VmSpec
    """The spec, with all defaults filled in."""

    state: VmState
    """The state of the VM."""

    stop: Stop | None = None
    """How the VM stopped. Present only if it is stopped."""


@dataclass(kw_only=True, slots=True)
class Forks:
    """The result of forking a VM."""

    children: list[ForkedChild]
    """The children, in the order of the request."""

    vm: Vm
    """The current state of the parent.

    Its disks have new overlays if the guest had written anything.
    """


@dataclass(kw_only=True, slots=True)
class LayerCounts:
    """The numbers of the layers of a disk at the start of a merge."""

    listed: int
    """The number of layers in the spec of the disk. They are below the merged layer."""

    unlisted: int
    """The number of layers in the file. The file stays empty if this is 0."""


@dataclass(kw_only=True, slots=True)
class LifecycleUpdate:
    """Changes to the reactions to lifecycle events."""

    deadline: DeadlineSpec | None = None
    """The new deadline, which counts from now.

    An empty deadline removes it. The VM can be in any state. A VM that was paused at its deadline
    stays paused until a client resumes it.
    """


@dataclass(kw_only=True, slots=True)
class MemoryUpdate:
    """Changes to the memory of a VM."""

    size: str | None = None
    """The new target size, from the size at boot up to ``max`` in the spec.

    The change is asynchronous, and the guest keeps memory that it cannot free.
    """


@dataclass(kw_only=True, slots=True)
class MergeUnlistedLayers:
    """A request to merge the layers of a disk that its spec does not contain."""

    file: PassedFile
    """An empty regular file for the merged layer, open for writing."""


@dataclass(kw_only=True, slots=True)
class MigrateVm:
    """A request to migrate a VM.

    The client connects to the destination first, with the request ``receiveVm``, and sends the open
    connection with this request.
    """

    connection: PassedFile
    """The connection to the destination: a stream socket."""

    copy_overlays: list[str] = field(default_factory=list)
    """The IDs of the disks whose persistent ``overlay`` is copied to the destination, which creates
    the file.

    The overlays of all other disks must be on storage that both hosts share. A
    ``temporary_overlay`` is always copied. This field is new in version 1.4 of the API. An earlier
    process refuses a request with this field.
    """

    max_pause_ms: int | None = None
    """The maximum pause of the guest for the transfer of the memory and the copied overlays that
    remain at the end, in milliseconds.

    Kiln estimates the pause from the speed of the transfer until then. If it would be longer, the
    migration fails and the guest continues to run. The default is 300.
    """


@dataclass(kw_only=True, slots=True)
class NetworkUpdate:
    """Changes to a network card."""

    reach: list[str] | None = None
    """The new list of destinations that the guest may reach, if Kiln created the network.

    The list also applies to existing connections. ``["everything"]`` removes the restriction.
    """

    receive_rate_limit: RateLimitSpec | None = None
    """The new rate limit for frames to the guest. An empty limit removes it."""

    send_rate_limit: RateLimitSpec | None = None
    """The new rate limit for frames from the guest. An empty limit removes it."""


@dataclass(kw_only=True, slots=True)
class PmemUpdate:
    """Changes to a pmem device."""

    rate_limit: RateLimitSpec | None = None
    """The new rate limit for syncs of the image: only ``operations`` and ``operations_burst``.

    An empty limit removes it.
    """


@dataclass(kw_only=True, slots=True)
class ReceiveVm:
    """A request to receive a VM from another process."""

    overrides: SpecOverrides = field(default_factory=SpecOverrides)
    """Changes of the host resources in the spec of the VM, such as the paths of its sockets."""


@dataclass(kw_only=True, slots=True)
class ReclaimedMemory:
    """The result of reclaiming the free memory of a guest."""

    size: str
    """The amount of host memory that was freed.

    It excludes free memory that the guest has never used. For a restored VM, it can include pages
    of the snapshot in the host's page cache, which remain there.
    """


@dataclass(kw_only=True, slots=True)
class RecordWorkingSet:
    """A request to record the working set of a restored VM."""

    file: PassedFile
    """The empty file that becomes ``working-set`` in the directory of the snapshot."""

    snapshot: str
    """The ``id`` of the snapshot that the VM was restored from, which must not have had a working
    set then.
    """


@dataclass(kw_only=True, slots=True)
class SerialUpdate:
    """Changes to the serial port."""

    rate_limit: RateLimitSpec | None = None
    """The new rate limit of the guest's output. An empty limit removes it."""


@dataclass(kw_only=True, slots=True)
class Snapshot:
    """A completed snapshot."""

    architecture: str
    """The architecture of the guest."""

    created: datetime
    """The time of creation, in UTC, in the format of RFC 3339."""

    disks: list[str] = field(default_factory=list)
    """The IDs of the disks in the snapshot."""

    id: str
    """The unique ID of the snapshot."""

    kiln: str
    """The version of Kiln that wrote the snapshot."""

    memory_size: str
    """The length of the guest memory in the snapshot.

    For a VM with a ``memory.max``, it includes the range for more memory, which is a multiple of
    2GiB. It can therefore exceed the maximum, but the unused part takes no disk space.
    """

    parent: str | None = None
    """The ID of the parent, if the snapshot is incremental."""


@dataclass(kw_only=True, slots=True)
class SnapshotFormats:
    """The supported versions of the snapshot format."""

    reads: list[int]
    """The versions that this Kiln reads."""

    writes: int
    """The version that this Kiln writes."""


@dataclass(kw_only=True, slots=True)
class UpdateVm:
    """Changes to a running VM.

    The fields are those of the spec, which has the new values from then on, except the size of a
    disk. Absent fields remain unchanged.
    """

    balloon: BalloonOverrides | None = None
    """The balloon."""

    cpu: CpuUpdate | None = None
    """The vCPUs."""

    disks: dict[str, DiskUpdate] = field(default_factory=dict)
    """The disks, keyed by ID."""

    lifecycle: LifecycleUpdate | None = None
    """The reactions to lifecycle events."""

    memory: MemoryUpdate | None = None
    """The memory."""

    metadata: dict[str, Any] | None = None
    """The new metadata document, which replaces the previous one.

    The spec must have had ``metadata`` when the VM was created, which can have been empty.
    """

    networks: dict[str, NetworkUpdate] = field(default_factory=dict)
    """The network cards, keyed by ID."""

    pmem: dict[str, PmemUpdate] = field(default_factory=dict)
    """The pmem devices, keyed by ID."""

    rate_limits: dict[str, RateLimitSpec] = field(default_factory=dict)
    """The shared rate limits, keyed by name."""

    serial: SerialUpdate | None = None
    """The serial port."""


@dataclass(kw_only=True, slots=True)
class UseMergedLayer:
    """A request to replace the lowest layers of a disk with one merged layer."""

    count: int
    """The number of layers in the file, counted from the lowest one: first those in the ``layers``
    of the disk, and then those that ``mergeUnlistedLayers`` has merged.
    """

    layer: PassedFile
    """The merged layer, open for reading only."""

    path: str
    """The absolute path of the merged layer, for the spec of the VM."""


@dataclass(kw_only=True, slots=True)
class Version:
    """The version and the capabilities of a Kiln process."""

    api: str
    """The version of the API.

    The major number is that in the paths, and the minor number increases with each addition.
    """

    features: list[str]
    """The features that VMs can use on this host. Empty if the host cannot run VMs."""

    launch_id: str | None = None
    """The ID that the option ``--launch-id`` gave to this process.

    A client that starts a process recognises it by this ID. Another process can serve at the same
    socket instead.
    """

    memory_protocol: list[int] = field(default_factory=list)
    """The supported versions of the memory server protocol."""

    snapshot_format: SnapshotFormats
    """The supported versions of the snapshot format."""

    version: str
    """The version of Kiln."""


@dataclass(kw_only=True, slots=True)
class VmList:
    """The VMs of a Kiln process."""

    vms: list[Vm]
    """The VMs."""


@dataclass(kw_only=True, slots=True)
class WorkingSet:
    """The memory that a VM has used since it was restored."""

    read_size: str
    """The amount of memory that was only read."""

    snapshot: str
    """The ``id`` of the snapshot that the VM was restored from."""

    written_size: str
    """The amount of memory that was written."""
