/**
 * The documents of Kiln's API, and its error codes.
 *
 * Written by `generate.ts` from `docs/openapi.json`. Do not edit.
 */

/** The codes of what can go wrong. A code never changes its meaning. */
export const ErrorCode = {
  /** The user may not open `/dev/kvm`. */
  KvmNotAllowed: "KILN-E0101",
  /** `/dev/kvm` does not exist. */
  NoKvm: "KILN-E0102",
  /** KVM lacks a capability. */
  KvmTooOld: "KILN-E0103",
  /** The host has reached a limit for memory, threads or open files. */
  HostExhausted: "KILN-E0104",
  /** The kernel refused to set up `io_uring` for a disk. */
  NoIoUring: "KILN-E0105",
  /** The API socket cannot be created. */
  ApiSocketNotMade: "KILN-E0106",
  /** The runtime directory of the user cannot be used. */
  RuntimeDirectoryNotUsable: "KILN-E0107",
  /** The process of a background VM did not start. */
  ProcessNotStarted: "KILN-E0108",
  /** The kernel of the host has pages of another size than 4 KiB. */
  HostPageSize: "KILN-E0109",
  /** The spec has an unknown field. */
  UnknownField: "KILN-E0201",
  /** The kernel or the initramfs does not fit in guest memory. */
  GuestMemoryTooSmall: "KILN-E0202",
  /** The kernel arguments are too long, or contain a null byte. */
  InvalidKernelArguments: "KILN-E0203",
  /** The spec is not valid TOML or JSON. */
  InvalidSpecSyntax: "KILN-E0204",
  /** A spec field has an invalid value. */
  InvalidValue: "KILN-E0205",
  /** A required spec field is missing. */
  MissingField: "KILN-E0206",
  /** The spec file cannot be read. */
  SpecNotRead: "KILN-E0207",
  /** The operation is not possible in the current state of the VM. */
  StateNotAllowed: "KILN-E0301",
  /** No VM has this name. */
  VmNotFound: "KILN-E0302",
  /** The process already has another VM. */
  VmExists: "KILN-E0303",
  /** A name prefix matches several VMs. */
  AmbiguousName: "KILN-E0304",
  /** A VM with this name already exists. */
  NameTaken: "KILN-E0305",
  /** The process of a VM ended without removing the VM. */
  ProcessGone: "KILN-E0306",
  /** The process of a VM does not respond, or sends an invalid response. */
  ProcessNotAnswering: "KILN-E0307",
  /** The VM has no console. */
  NoConsole: "KILN-E0308",
  /** The console has the maximum number of clients. */
  ConsoleFull: "KILN-E0309",
  /** The VM has no balloon. */
  NoBalloon: "KILN-E0310",
  /** The VM has no vsock device. */
  NoVsock: "KILN-E0311",
  /** The VM was not created for hotplug. */
  NotHotpluggable: "KILN-E0312",
  /** The VM has no device with this ID. */
  DeviceNotFound: "KILN-E0313",
  /** The VM has another device with this ID. */
  DeviceExists: "KILN-E0314",
  /** A debugger is attached to the VM. */
  DebuggerAttached: "KILN-E0315",
  /** The deadline of a VM has passed. */
  DeadlinePassed: "KILN-E0316",
  /** The file of a disk cannot be opened. */
  DiskNotOpened: "KILN-E0401",
  /** The path of a disk is neither a regular file nor a block device. */
  NotADisk: "KILN-E0402",
  /** Another process uses a disk. */
  DiskInUse: "KILN-E0403",
  /** The tap device does not exist. */
  NoTap: "KILN-E0404",
  /** Another process uses a tap device. */
  TapInUse: "KILN-E0405",
  /** The process lacks the permission to use a tap device. */
  TapNotAllowed: "KILN-E0406",
  /** The vsock socket cannot be created. */
  VsockSocketNotMade: "KILN-E0407",
  /** The kernel or the initramfs cannot be read. */
  KernelNotRead: "KILN-E0408",
  /** The format of the kernel is not supported. */
  KernelNotSupported: "KILN-E0409",
  /** The console output file cannot be opened. */
  ConsoleNotOpened: "KILN-E0410",
  /** A network for the VM cannot be created. */
  NetworkNotMade: "KILN-E0411",
  /** A disk has no content. */
  DiskEmpty: "KILN-E0412",
  /** The overlay of a disk is invalid, or belongs to another disk. */
  OverlayNotUsable: "KILN-E0413",
  /** A disk of a running VM cannot be changed to the requested size. */
  DiskSizeNotPossible: "KILN-E0414",
  /** A userspace network for the VM cannot be created. */
  UserNetworkNotMade: "KILN-E0415",
  /** The spec names a file descriptor that was not passed. */
  DescriptorNotPassed: "KILN-E0416",
  /** The host lacks a CPU feature of the CPU profile. */
  CpuProfileNotMet: "KILN-E0417",
  /** A host directory cannot be shared with the guest. */
  ShareNotServed: "KILN-E0418",
  /** KVM on the host does not offer nested virtualization. */
  NestedVirtualizationNotOffered: "KILN-E0419",
  /** The host does not offer vhost-net to the VM. */
  VhostNotOffered: "KILN-E0420",
  /** The back end of a vhost-user device cannot be reached, or does not support the device. */
  BackEndNotUsable: "KILN-E0421",
  /** The size of a writable image of a pmem device is not a multiple of 2 MiB. */
  ImageSizeNotSupported: "KILN-E0422",
  /** The disk server does not provide the image of a disk. */
  DiskNotServed: "KILN-E0423",
  /** The file for the crash dump after a panic cannot be used. */
  PanicDumpNotOpened: "KILN-E0424",
  /** The image of a disk is invalid in its format, or needs an unsupported feature. */
  ImageNotUsable: "KILN-E0425",
  /** The host has no PCI device at an address. */
  HostDeviceNotFound: "KILN-E0426",
  /** The host still uses a PCI device, or has no IOMMU for it. */
  HostDeviceNotReady: "KILN-E0427",
  /** A PCI device of the host cannot be passed through. */
  HostDeviceNotUsable: "KILN-E0428",
  /** The process may not lock the guest memory for PCI devices. */
  LockedMemoryLimit: "KILN-E0429",
  /** The guest memory exceeds the physical addresses of the guest. */
  AddressesTooShort: "KILN-E0430",
  /** The directory for the snapshot after a panic cannot be used. */
  PanicSnapshotNotOpened: "KILN-E0431",
  /** A saved VM cannot be restored on this host, or at all. */
  StateNotRestorable: "KILN-E0501",
  /** A snapshot of the VM is being written. */
  SnapshotInProgress: "KILN-E0502",
  /** A snapshot cannot be written to its files. */
  SnapshotNotWritten: "KILN-E0503",
  /** The VM ended while its snapshot was written. */
  SnapshotInterrupted: "KILN-E0504",
  /** A snapshot file cannot be read, or is not a snapshot file. */
  SnapshotNotRead: "KILN-E0505",
  /** A snapshot is incomplete, or was modified. */
  SnapshotDamaged: "KILN-E0506",
  /** This version of Kiln does not support the snapshot format. */
  SnapshotFormatNotSupported: "KILN-E0507",
  /** The memory server of a VM did not provide its memory. */
  MemoryNotServed: "KILN-E0508",
  /** The changes since the parent of an incremental snapshot are unknown. */
  ChangesUnknown: "KILN-E0509",
  /** The parent of a snapshot is missing. */
  SnapshotParentMissing: "KILN-E0510",
  /** The VM was not created as forkable. */
  NotForkable: "KILN-E0511",
  /** The VM has a device that its clones cannot share. */
  DeviceNotForkable: "KILN-E0512",
  /** A disk cannot be included in a snapshot, or must be included. */
  DiskNotSaveable: "KILN-E0513",
  /** The working set of a restored VM is unknown. */
  WorkingSetUnknown: "KILN-E0514",
  /** A VM cannot be restored directly from this snapshot stream. */
  StreamNotRestorable: "KILN-E0515",
  /**
   * An operation needs state or memory writes that only a vhost-user back end or a PCI device of
   * the host knows.
   */
  HiddenByBackEnd: "KILN-E0516",
  /** The image of a pmem device can no longer be read. */
  ImageLost: "KILN-E0517",
  /** The connection between the hosts of a migration ended early. */
  MigrationInterrupted: "KILN-E0518",
  /** The other side of a migration does not support this kind of migration. */
  MigrationNotSupported: "KILN-E0519",
  /** The destination of a migration cannot run the VM. */
  MigrationRefused: "KILN-E0520",
  /** The guest writes too much memory for a migration with a short pause. */
  MigrationPauseTooLong: "KILN-E0521",
  /** The connection ended during the handover of a VM, so the VM may run on the destination. */
  MigrationOutcomeUnknown: "KILN-E0522",
  /** The request is not valid HTTP, or its content is malformed. */
  MalformedRequest: "KILN-E0701",
  /** The API has no such path. */
  NoSuchPath: "KILN-E0702",
  /** The path does not support the method. */
  MethodNotAllowed: "KILN-E0703",
  /** The request is too large. */
  RequestTooLarge: "KILN-E0704",
  /** The path requires an HTTP upgrade. */
  UpgradeRequired: "KILN-E0705",
  /** Creating a jail requires root. */
  JailNeedsRoot: "KILN-E0801",
  /** The directory cannot be used as a jail root. */
  JailRootNotUsable: "KILN-E0802",
  /** The control group cannot be created, configured or joined. */
  JailControlGroupNotUsable: "KILN-E0803",
  /** The process cannot enter a namespace. */
  JailNamespaceNotEntered: "KILN-E0804",
  /** The process cannot drop its privileges. */
  JailRightsNotDropped: "KILN-E0805",
  /** A vCPU cannot continue. */
  GuestStuck: "KILN-E0901",
  /** A vCPU shut down after an unhandled fault (triple fault). */
  GuestShutDown: "KILN-E0902",
  /** A device does not complete an operation. */
  DeviceStuck: "KILN-E0903",
  /** The guest agent does not respond. */
  AgentNotReached: "KILN-E0904",
  /** The guest agent cannot carry out the request. */
  AgentRefused: "KILN-E0905",
  /** Files could not be read or written on the host. */
  FilesNotCopied: "KILN-E0906",
  /** The guest kernel panicked. */
  GuestPanicked: "KILN-E0907",
  /** The guest has not released a device in time. */
  DeviceNotReleased: "KILN-E0908",
  /** The guest agent is too old for the request. */
  AgentTooOld: "KILN-E0909",
  /** The guest sent more data than permitted. */
  GuestDataTooLarge: "KILN-E0910",
  /** The program of a container image could not start, or its guest failed. */
  ProgramNotStarted: "KILN-E0911",
  /** Kiln cannot listen on an address. */
  AddressNotUsable: "KILN-E1001",
  /** A certificate or key cannot be used. */
  CertificateNotUsable: "KILN-E1002",
  /** The host of a remote VM cannot be reached, or the TLS handshake failed. */
  HostNotReached: "KILN-E1003",
  /** The operation works only on the host of the VM. */
  NotPossibleRemotely: "KILN-E1004",
  /** The server of a remote VM refused the access token or the certificate of the client. */
  AccessDenied: "KILN-E1005",
  /** The store has no such container image. */
  ContainerImageNotFound: "KILN-E1101",
  /** A container image is invalid, or Kiln does not support it. */
  ContainerImageNotUsable: "KILN-E1102",
  /** The store for container images cannot be read or written. */
  ImageStoreNotUsable: "KILN-E1103",
  /** A VM uses the disk of a container image. */
  ContainerImageInUse: "KILN-E1104",
  /** The kernel or the guest agent for VMs from container images is not installed. */
  BootFilesNotFound: "KILN-E1105",
  /** A container image does not support the architecture of the host. */
  ContainerImagePlatform: "KILN-E1106",
  /** A registry has sent content with a wrong digest. */
  RegistryContentWrong: "KILN-E1107",
  /** A registry denies access to a container image. */
  RegistryAccessDenied: "KILN-E1108",
  /** A registry accepts no more requests from the user for now. */
  RegistryRateLimit: "KILN-E1109",
  /** A registry cannot be reached. */
  RegistryNotReachable: "KILN-E1110",
  /** A registry has failed, or does not follow the protocol. */
  RegistryResponse: "KILN-E1111",
  /** A bug in Kiln. */
  Internal: "KILN-E9901",
} as const;

/** One of the error codes. */
export type ErrorCode = (typeof ErrorCode)[keyof typeof ErrorCode];

/** A request to add a disk to a running VM. */
export interface AddDisk {
  /**
   * The disk. All paths must be absolute, and `layers` must be empty. The `id` is the one in the
   * path of the request.
   */
  disk: DiskSpec;
  /**
   * The image or block device, open for reading. If the guest writes to the disk itself, the file
   * is also open for writing.
   *
   * If the disk has a `server`, this is a connection to the server instead: a non-blocking Unix
   * socket of type `SOCK_SEQPACKET`, over which the client has sent `hello`. The answer of the
   * server must have arrived, and the client must not have read it.
   */
  image: PassedFile;
  /** The overlay, if the disk has an `overlay` or a `temporary_overlay`. */
  overlay?: OverlayFiles | null;
  /**
   * The directory of the socket, if the disk has a `server`. It can be open with `O_PATH`. Kiln
   * uses it to connect again after a restart of the server.
   */
  server_directory?: PassedFile | null;
}

/**
 * A request to add a PCI device of the host to a running VM.
 *
 * VFIO has two interfaces. With the newer one, `device` is the file of the device in
 * `/dev/vfio/devices`, and `memory` is `/dev/iommu`. With the older one, `device` is the file of
 * the IOMMU group in `/dev/vfio`, `memory` is `/dev/vfio/vfio`, and `group` is the number of the
 * group.
 */
export interface AddHostDevice {
  /** The file of the device or of its IOMMU group, open for reading and writing. */
  device: PassedFile;
  /** The number of the IOMMU group, with the older interface. */
  group?: number | null;
  /** The device. The `id` is the one in the path of the request. */
  host_device: HostDeviceSpec;
  /** The file for the memory that the device can access, open for reading and writing. */
  memory: PassedFile;
}

/** A request to add a network card to a running VM. */
export interface AddNetwork {
  /** The address at which the host reaches the guest, if the backend is `automatic`. */
  address?: string | null;
  /**
   * An open tap device with a 12-byte header before each frame. If the backend is `user`, this is a
   * stream socket connected to passt, where the length of each frame precedes it as a 32-bit
   * big-endian number.
   */
  device: PassedFile;
  /** The MTU of the network in bytes. */
  mtu: number;
  /** The network card. The `id` is the one in the path of the request. */
  network: NetworkSpec;
  /** The files of the other queues of the tap device, if the card has several `queues`. */
  other_queues?: PassedFile[];
  /**
   * A file that the VM keeps open for as long as it has the card, if the backend is `automatic`:
   * the netlink socket that owns the host's packet filter rules.
   */
  rules?: PassedFile | null;
  /**
   * Open files of `/dev/vhost-net`, one for each of the `queues`, if the card has `vhost`. No other
   * process may use them, and the client must close them after the request.
   */
  vhost?: PassedFile[];
}

/** A request to add a pmem device to a running VM. */
export interface AddPmem {
  /** The image, open for reading and writing, or only for reading if the device is read-only. */
  image: PassedFile;
  /**
   * The pmem device. The `path` must be absolute, and the `id` is the one in the path of the
   * request.
   */
  pmem: PmemSpec;
}

/** A request to add a shared directory to a running VM. */
export interface AddShare {
  /**
   * The directory, open with `O_RDONLY`. If the guest may write to it, the directory is also open
   * with `O_APPEND`, and otherwise without. The flag has no other effect on a directory. The
   * process that serves the directory derives the access of the guest from it.
   */
  directory: PassedFile;
  /**
   * The shared directory. The `path` must be absolute, and the `tag` is the one in the path of the
   * request.
   */
  share: ShareSpec;
}

/** A request to add a vhost-user device to a running VM. */
export interface AddVhostUser {
  /** A non-blocking connection to the `socket`, over which the client has sent nothing. */
  connection: PassedFile;
  /**
   * The directory of the `socket`, open with `O_PATH`. Kiln uses it to connect again after a
   * restart of the back end.
   */
  directory: PassedFile;
  /**
   * The vhost-user device. The `socket` must be absolute, and the `id` is the one in the path of
   * the request.
   */
  vhost_user: VhostUserSpec;
}

/** Changed settings of the balloon. */
export interface BalloonOverrides {
  /** The new target size of the balloon. */
  size?: string;
}

/**
 * The memory balloon of a VM. The host reclaims the memory that the guest puts into the balloon or
 * reports as free.
 */
export interface BalloonSpec {
  /**
   * Whether the guest takes memory back from the balloon before its kernel kills a process for lack
   * of memory.
   */
  deflate_on_oom?: boolean;
  /**
   * Whether the guest continuously reports free memory to the host. The guest can use that memory
   * again at any time.
   */
  free_page_reporting?: boolean;
  /**
   * The target size of the balloon, a multiple of 4KiB. The guest cannot use this memory, except
   * through `deflate_on_oom`. The size can be changed while the VM runs.
   */
  size?: string;
}

/** The state of a VM's balloon. */
export interface BalloonStatus {
  /** The size that the guest has reported. */
  actual_size: string;
  /**
   * The guest's memory statistics. Absent if the guest is not running or has not answered in time.
   */
  guest?: GuestMemoryUse | null;
  /** The target size, as in the spec. */
  size: string;
}

/** Changed paths of the boot images, which are used when the VM starts again. */
export interface BootOverrides {
  /** The path of the UEFI firmware. */
  firmware?: string | null;
  /** The path of the initramfs. */
  initramfs?: string | null;
  /** The path of the kernel. */
  kernel?: string | null;
}

/** The boot images and the kernel command line. */
export interface BootSpec {
  /**
   * The kernel command line. By default, Kiln generates it from the devices of the VM, and appends
   * the one in a unified kernel image.
   */
  arguments?: string | null;
  /** Arguments that are appended to the kernel command line. */
  extra_arguments?: string | null;
  /**
   * UEFI firmware to start instead of a kernel: `CLOUDHV.fd` of EDK2, or
   * `rust-hypervisor-firmware`. It starts the boot loader of the first bootable disk, which selects
   * the kernel and its arguments. Only for x86-64.
   */
  firmware?: string | null;
  /** The initial RAM filesystem. It replaces the one in a unified kernel image. */
  initramfs?: string | null;
  /**
   * The kernel: an ELF file such as `vmlinux`, or a `bzImage`. On aarch64, a file in the format
   * `Image`, which can be compressed. On both, also a unified kernel image. Required without
   * `firmware`.
   */
  kernel?: string | null;
}

/**
 * A processor architecture.
 *
 * - `"x86-64"`: The 64-bit architecture of Intel and AMD.
 * - `"aarch64"`: The 64-bit architecture of Arm.
 */
export type CpuArchitecture =
  | "x86-64"
  | "aarch64";

/**
 * A microarchitecture level of x86-64.
 *
 * - `"x86-64-v2"`: SSE4.2 and POPCNT: processors since about 2009.
 * - `"x86-64-v3"`: AVX2, BMI and FMA: Intel since Haswell, AMD since Zen.
 * - `"x86-64-v4"`: AVX-512: Intel servers since Skylake, AMD since Zen 4.
 */
export type CpuLevel =
  | "x86-64-v2"
  | "x86-64-v3"
  | "x86-64-v4";

/**
 * The CPU that the guest sees, so that the guest can move between hosts with different processors.
 * With `level` or `features`, the guest gets exactly these features. Without either, it gets the
 * features of the host.
 */
export interface CpuProfile {
  /** The width of physical addresses in bits. The default is that of the host. */
  address_bits?: number | null;
  /** The architecture of the hosts. The default is x86-64. */
  architecture?: CpuArchitecture;
  /**
   * Additional features, by their names in Linux, such as `aes`. The host must support all of them.
   */
  features?: string[];
  /** The microarchitecture level of x86-64, together with the mitigations that the host offers. */
  level?: CpuLevel | null;
  /**
   * The required model of the host's processor, for aarch64: the value of `MIDR_EL1` in hexadecimal
   * notation, such as `0x413fd0c1`. The default is any model.
   */
  midr?: string | null;
  /**
   * The processor model that the guest sees, for x86-64. The default is that of the host. Kernels
   * choose mitigations by the model.
   */
  signature?: CpuSignature | null;
  /** The required vendor of the host's processor, for x86-64. The default is any vendor. */
  vendor?: CpuVendor | null;
  /** Features to hide from the guest, together with all features that depend on them. */
  without?: string[];
}

/** A processor model, in the numbers that `lscpu` shows. */
export interface CpuSignature {
  /** The family. */
  family: number;
  /** The model within the family. */
  model: number;
  /** The revision of the model. */
  stepping: number;
}

/** The vCPUs of a VM. */
export interface CpuSpec {
  /** The number of vCPUs. With a `max`, the number can be changed while the VM runs. */
  count?: number;
  /**
   * Whether the guest has the Hyper-V interface of KVM. Windows requires it for an efficient clock,
   * and for not failing when the VM was paused. Linux guests do not need it. Only for x86-64.
   */
  hyper_v?: boolean;
  /**
   * The maximum number of vCPUs while the VM runs. By default, the number is fixed. Each possible
   * vCPU needs a thread and some memory of the host, even if the guest cannot use it.
   */
  max?: number | null;
  /**
   * Whether the guest can run VMs itself. This exposes more of the host's kernel to the guest. Only
   * for x86-64.
   */
  nested_virtualization?: boolean;
  /** Whether the guest can use hardware performance counters. They make some boots slower. */
  performance_counters?: boolean;
  /**
   * The CPU features of the guest, for guests that move between hosts with different processors.
   * The default is all features of the host.
   */
  profile?: CpuProfile | null;
}

/** Changes to the vCPUs of a VM. */
export interface CpuUpdate {
  /**
   * The new number of vCPUs, from 1 up to `max` in the spec. The guest can use additional vCPUs at
   * once, and releases vCPUs asynchronously.
   */
  count?: number | null;
}

/**
 * A processor vendor.
 *
 * - `"intel"`: Intel, and vendors whose processors use the same feature flags.
 * - `"amd"`: AMD, and Hygon, whose processors are based on AMD's.
 */
export type CpuVendor =
  | "intel"
  | "amd";

/**
 * A request to write a crash dump: an ELF core file with the memory of the guest and the registers
 * of its vCPUs, for debuggers such as `crash` and `drgn`.
 */
export interface CreateDump {
  /** An empty regular file for the dump. The guest runs while most of its memory is copied. */
  file?: PassedFile | null;
  /** Writes the dump sequentially. The VM is paused until all of it is written. */
  stream?: StreamedDump | null;
}

/**
 * A request to fork a VM. All children continue from the same instant of the parent, with its
 * memory and disk contents.
 */
export interface CreateForks {
  /** The children. Each is a VM in a process of its own. */
  children: NewChild[];
  /**
   * New overlays for the parent, keyed by disk ID: one for each disk with an overlay. The writes so
   * far become a read-only layer that all of the VMs share. If the guest has written nothing since
   * the last fork, the parent keeps its overlay and does not use the new one.
   */
  disks?: Record<string, NewOverlay>;
  /**
   * Whether the children run at once. Otherwise they are paused. The parent resumes in either case
   * if it was running.
   */
  start?: boolean;
}

/**
 * A request to create a snapshot, either as the files of a directory or as a stream. The client
 * opens the files and sends them with the request.
 */
export interface CreateSnapshot {
  /**
   * The disks to include, keyed by disk ID, each with an empty file that becomes `disk-ID` in the
   * snapshot directory. A disk with an `overlay` can be included, and one with a
   * `temporary_overlay` must be.
   */
  disks?: Record<string, PassedFile>;
  /** Makes the snapshot incremental. Without this, the snapshot is full. */
  incremental?: Incremental | null;
  /** The empty file that becomes `memory` in the snapshot directory. */
  memory?: PassedFile | null;
  /** The empty file that becomes `state` in the snapshot directory. */
  state?: PassedFile | null;
  /** Writes the snapshot as a stream. No other field can be set together with this one. */
  stream?: StreamedSnapshot | null;
}

/** A request to create a VM, either from a spec or from a snapshot. */
export interface CreateVm {
  /**
   * Networks that the client has created, for example with `kiln network create`, keyed by the ID
   * of the network card. The cards must have the backend `automatic`. A process without the
   * privileges for such a network, as in a jail, needs one for each of these cards. In this
   * request, `{"fd": N}` has the same meaning as the path `/dev/fd/N`: the numbers are names, and
   * the client sends the open files in ascending order of the numbers.
   */
  networks?: Record<string, NewNetwork>;
  /** The snapshot to restore the VM from. */
  snapshot?: SavedVm | null;
  /** The spec of a new VM. All paths in it are absolute. */
  spec?: VmSpec | null;
  /** Whether to start a new VM, or resume a restored one, at once. */
  start?: boolean;
}

/**
 * What happens to a VM whose deadline passes. In both cases, the VM cannot run again until a client
 * extends or removes the deadline.
 *
 * - `"pause"`: The VM is paused.
 * - `"stop"`: The VM is killed.
 */
export type DeadlineAction =
  | "pause"
  | "stop";

/**
 * A deadline that a client must extend before it passes. A deadline without any field has no
 * effect, and removes an existing one.
 */
export interface DeadlineSpec {
  /** What happens when the deadline passes. */
  action?: DeadlineAction | null;
  /**
   * The time until the deadline, in milliseconds. It counts from the creation of the VM in its
   * process, or from the last change of the deadline, and includes the time during which the host
   * is suspended.
   */
  after_ms?: number | null;
}

/**
 * The image format of a disk.
 *
 * - `"raw"`: The content of the disk, byte for byte.
 * - `"qcow2"`: The format of QEMU, in version 2 or 3.
 * - `"vhd"`: The format of Virtual PC, older versions of Hyper-V, and Azure.
 * - `"vhdx"`: The format of Hyper-V.
 * - `"vmdk"`: The format of `VMware`.
 */
export type DiskFormat =
  | "raw"
  | "qcow2"
  | "vhd"
  | "vhdx"
  | "vmdk";

/** The changed host side of a disk. */
export interface DiskOverrides {
  /**
   * Whether the disk bypasses the page cache of the host. The files of a snapshot on a tmpfs
   * require `false`.
   */
  direct_io?: boolean | null;
  /**
   * The disk server for layers, in place of the previous one. The layers from the previous server
   * keep the names of their images, unless `layers` replaces them.
   */
  layer_server?: LayerServerSpec | null;
  /**
   * All layers below the overlay that are not part of a snapshot. They replace a saved layer that
   * was passed as an open file, such as `/dev/fd/N/NAME`.
   */
  layers?: string[] | null;
  /**
   * The path of the overlay. If the snapshot contains the disk, this is a new overlay. Otherwise,
   * the file must be the overlay of the saved VM, or a copy, with the contents from the time of the
   * snapshot.
   */
  overlay?: string | null;
  /**
   * The path of the image or block device, or of the socket of the disk server. The size and the
   * contents of the disk must be the same as at the time of the snapshot.
   */
  path?: string | null;
  /** The rate limit of the disk. An empty limit removes it. */
  rate_limit?: RateLimitSpec | null;
  /** The name of the entry of `rate_limits` that the disk shares with other devices. */
  rate_limit_group?: string | null;
  /** All further files of an image that is not `raw`, such as backing files. */
  referenced_files?: string[] | null;
  /** The directory for a new temporary overlay. The snapshot must contain the disk. */
  temporary_overlay?: string | null;
}

/** An image that a disk server fetches on demand. */
export interface DiskServerSpec {
  /** The name of the image. Only the server interprets it. */
  image: string;
  /** The action if a read exceeds the timeout. */
  on_timeout?: OnDiskTimeout;
  /**
   * How long a read of the guest waits for the server, in milliseconds. The same limit applies to
   * the first connection to the server. The default is 60000.
   */
  timeout_ms?: number | null;
}

/** A disk. */
export interface DiskSpec {
  /**
   * Whether the disk bypasses the page cache of the host, for its image, its overlay and its
   * layers. The memory use of the host is then predictable, but repeated reads reach the storage.
   * The file systems must support direct I/O, which a tmpfs does not. Not available with a disk
   * server. The size of an image that the guest writes to must be a multiple of the block size of
   * the storage, at most 4096 bytes.
   */
  direct_io?: boolean;
  /**
   * The image format. Kiln never guesses the format from the contents. The guest cannot write to an
   * image that is not `raw`, so the disk requires an overlay or `read_only`.
   */
  format?: DiskFormat;
  /** The ID of the disk. The default is `disk0` for the first disk. */
  id?: string | null;
  /**
   * The disk server for the layers whose path begins with that of its socket. It provides the file
   * of each layer on demand while the guest runs.
   */
  layer_server?: LayerServerSpec | null;
  /**
   * Read-only overlays between the disk and `overlay`, the lowest first, which were frozen when the
   * VM was forked. Any number of VMs can share them. Layers from temporary overlays have no path
   * and are not listed. `/dev/fd/N/NAME` is a file in an open directory that the client sends with
   * the request. With `layer_server`, `SOCKET/IMAGE` is an image of this server.
   */
  layers?: string[];
  /**
   * The path of a file that receives all writes of the guest, while the disk remains unmodified.
   * VMs with separate overlays can share a disk. A missing or empty file is a new overlay.
   */
  overlay?: string | null;
  /**
   * The path of the image or block device. With `server`, the path of the Unix socket of the disk
   * server.
   */
  path: string;
  /**
   * The number of queues for requests. With several queues, the vCPUs of the guest send requests in
   * parallel, and the threads of `io.workers` serve them. Linux uses at most one for each vCPU. All
   * queues share the rate limits.
   */
  queues?: number;
  /** The rate limit of the disk. A flush counts as one operation without bytes. */
  rate_limit?: RateLimitSpec | null;
  /**
   * The name of the entry of `rate_limits` that the disk shares with other devices. That limit
   * applies in addition to `rate_limit`.
   */
  rate_limit_group?: string | null;
  /** Whether the disk is read-only for the guest. */
  read_only?: boolean;
  /**
   * All further files of an image that is not `raw`, such as the backing files of a `qcow2` image.
   * Kiln opens no file that only the image names. A name in the image selects the file in this list
   * with the same file name, in any directory.
   */
  referenced_files?: string[];
  /**
   * The settings of a disk server, a program that fetches the image on demand while the guest runs.
   * The guest cannot write to the image, so the disk requires an overlay or `read_only`.
   */
  server?: DiskServerSpec | null;
  /**
   * The minimum size of a disk with an overlay, which can be larger than its image. The part beyond
   * the end of the image initially contains zeros. The default is the size of the image. If the
   * overlay already has a larger disk, for example after a resize, that size applies.
   */
  size?: string;
  /**
   * The directory for an unnamed overlay that is discarded with the VM, in place of `overlay`.
   * Flushes are free, because the data does not outlive the VM.
   */
  temporary_overlay?: string | null;
}

/** Changes to a disk. */
export interface DiskUpdate {
  /** The new rate limit. An empty limit removes it. */
  rate_limit?: RateLimitSpec | null;
  /**
   * The new size, a multiple of 512 bytes. A disk with an overlay can only grow. Without an
   * overlay, a smaller file is grown, if the guest can write to it. Any other file or block device
   * must already have this size.
   */
  size?: string;
}

/** A completed crash dump. */
export interface Dump {
  /**
   * The release of the guest's Linux kernel, such as `6.12.63`. Without this, the memory has no
   * description of a Linux kernel (`VMCOREINFO`), and debuggers may not recognise the dump.
   */
  kernel?: string | null;
}

/** An event in the life of a VM. */
export type Event = {
  /** The number of the event. Numbers increase, also across processes of the same VM. */
  id: number;
  /** The time of the event, in UTC, in the format of RFC 3339. */
  time: string;
} & (
  | {
      /** The VM was created. */
      type: "created";
    }
  | {
      /** The VM started. */
      type: "started";
    }
  | {
      /** The VM was paused. */
      type: "paused";
    }
  | {
      /** The VM resumed. */
      type: "resumed";
    }
  | {
      /**
       * All memory of the restored VM is present. The VM no longer needs the memory server or the
       * memory files of the snapshots.
       */
      type: "memory-restored";
    }
  | {
      /**
       * The guest has reached the requested memory size. This event is sent once for each request,
       * except for one that was superseded by a later request. A guest loses its hotplugged memory
       * in a reboot, so the event is sent again when the guest has the memory again.
       */
      type: "memory-resized";
      /** The memory size. */
      size: string;
    }
  | {
      /**
       * The guest has the requested number of vCPUs. This event is sent once for each request,
       * except for one that was superseded by a later request.
       */
      type: "vcpus-resized";
      /** The number of vCPUs. */
      count: number;
    }
  | {
      /**
       * A part of a snapshot was written. This event is sent at most twenty times for each
       * snapshot, and never for one that completes within 100 ms.
       */
      type: "snapshot-progress";
      /**
       * The total amount of memory and disk data. It grows once, because the disks are not included
       * before all memory is copied. The files can be smaller, because zeros are stored as holes.
       */
      size: string;
      /** The ID of the snapshot. */
      snapshot: string;
      /**
       * The amount of memory and disk data that has been processed. The host may still have to
       * write some of it to storage.
       */
      written: string;
    }
  | {
      /** A disk was added to the running VM. */
      type: "disk-added";
      /** The ID of the disk. */
      disk: string;
    }
  | {
      /** The guest has released a disk, and the VM no longer has it. */
      type: "disk-removed";
      /** The ID of the disk. */
      disk: string;
    }
  | {
      /** A network card was added to the running VM. */
      type: "network-added";
      /** The ID of the network card. */
      network: string;
    }
  | {
      /** The guest has released a network card, and the VM no longer has it. */
      type: "network-removed";
      /** The ID of the network card. */
      network: string;
    }
  | {
      /** A shared directory was added to the running VM. */
      type: "share-added";
      /** The tag of the share. */
      share: string;
    }
  | {
      /** The guest has released a shared directory, and the VM no longer has it. */
      type: "share-removed";
      /** The tag of the share. */
      share: string;
    }
  | {
      /** A vhost-user device was added to the running VM. */
      type: "vhost-user-added";
      /** The ID of the vhost-user device. */
      vhost_user: string;
    }
  | {
      /** The guest has released a vhost-user device, and the VM no longer has it. */
      type: "vhost-user-removed";
      /** The ID of the vhost-user device. */
      vhost_user: string;
    }
  | {
      /** A pmem device was added to the running VM. */
      type: "pmem-added";
      /** The ID of the pmem device. */
      pmem: string;
    }
  | {
      /** The guest has released a pmem device, and the VM no longer has it. */
      type: "pmem-removed";
      /** The ID of the pmem device. */
      pmem: string;
    }
  | {
      /** A PCI device of the host was added to the running VM. */
      type: "host-device-added";
      /** The ID of the device. */
      host_device: string;
    }
  | {
      /** The guest has released a PCI device of the host, and the host can use it again. */
      type: "host-device-removed";
      /** The ID of the device. */
      host_device: string;
    }
  | {
      /** The guest was asked to shut down. */
      type: "shutdown-requested";
    }
  | {
      /**
       * The guest kernel panicked. The VM continues to run, unless `lifecycle.on_panic` is `stop`.
       */
      type: "panicked";
    }
  | {
      /** The guest rebooted, and the VM continues to run. */
      type: "rebooted";
    }
  | {
      /**
       * The deadline of the VM passed. A VM that was running is now paused or stopped, which the
       * next event reports.
       */
      type: "deadline-passed";
    }
  | {
      /** The VM stopped. */
      type: "stopped";
      /** The reason. */
      stop: Stop;
    }
  | {
      /** Earlier events, up to this one, are no longer available. */
      type: "missed";
    }
);

/** The result of creating one child. */
export interface ForkedChild {
  /** The name of the child. */
  name: string;
  /** The reason why the host refused to create the process, if it did. */
  problem?: Problem | null;
  /**
   * The process of the child. The VM may not be ready yet. The API of the child responds as soon as
   * it is.
   */
  process?: HostProcess | null;
}

/** The result of forking a VM. */
export interface Forks {
  /** The children, in the order of the request. */
  children: ForkedChild[];
  /**
   * The current state of the parent. Its disks have new overlays if the guest had written anything.
   */
  vm: Vm;
}

/** Memory statistics reported by the guest. The guest is not trusted, and may omit any of them. */
export interface GuestMemoryUse {
  /** Memory that programs can still obtain without swapping. */
  available?: string;
  /** Memory that caches file contents and can be reclaimed. */
  file_caches?: string;
  /** Unused memory. */
  free?: string;
  /** The number of page faults since boot that waited for a disk. */
  major_faults?: number | null;
  /** The number of all other page faults since boot. */
  minor_faults?: number | null;
  /** The number of processes that the guest kernel has killed for lack of memory since boot. */
  out_of_memory_kills?: number | null;
  /** The amount of data read from swap space since boot. */
  swapped_in?: string;
  /** The amount of data written to swap space since boot. */
  swapped_out?: string;
  /**
   * The memory usable by the guest, without what its kernel reserves at boot. Linux includes the
   * balloon only if `deflate_on_oom` is set.
   */
  total?: string;
}

/**
 * A PCI device of the host that the guest uses with its own driver, such as an NVMe disk, a network
 * card or a virtual function of one. The device must be bound to `vfio-pci`, and belongs to the VM
 * as long as the VM exists.
 */
export interface HostDeviceSpec {
  /** The PCI address on the host, such as `0000:01:00.0`. `lspci -D` lists the addresses. */
  address: string;
  /** The ID of the device. The default is `host0` for the first device. */
  id?: string | null;
}

/** A process on the host. */
export interface HostProcess {
  /** The process ID. */
  id: number;
}

/**
 * The pages of the host that contain guest memory.
 *
 * - `"transparent"`: Huge pages of 2 MiB if the host has free ones, and otherwise pages of 4 KiB.
 * - `"off"`: Pages of 4 KiB. An idle guest needs less memory of the host, but every guest is
 *   slower.
 * - `"reserved-2MiB"`: Pages of 2 MiB that the administrator has reserved (`vm.nr_hugepages`). The
 *   host sets all memory of the VM aside until the VM is removed.
 * - `"reserved-1GiB"`: Like `reserved-2MiB`, with pages of 1 GiB.
 */
export type HugePages =
  | "transparent"
  | "off"
  | "reserved-2MiB"
  | "reserved-1GiB";

/**
 * The parent of an incremental snapshot. The snapshot contains only the changes since the parent,
 * in memory and on the disks that are in both. The VM needs `memory.track_changes`.
 */
export interface Incremental {
  /** The empty file that becomes `changed-pages` in the snapshot directory. */
  changed_pages: PassedFile;
  /**
   * The `id` of the VM's last snapshot or, if there is none since the restore, of the snapshot that
   * the VM was restored from.
   */
  parent: string;
}

/** Changed settings of the I/O threads. */
export interface IoOverrides {
  /** The number of threads that serve device queues. */
  workers?: number | null;
}

/** Settings of the I/O threads. */
export interface IoSpec {
  /** The number of threads that serve device queues. */
  workers?: number;
}

/** The numbers of the layers of a disk at the start of a merge. */
export interface LayerCounts {
  /** The number of layers in the spec of the disk. They are below the merged layer. */
  listed: number;
  /** The number of layers in the file. The file stays empty if this is 0. */
  unlisted: number;
}

/** A disk server that provides layers on demand. */
export interface LayerServerSpec {
  /** The action if a read exceeds the timeout. */
  on_timeout?: OnDiskTimeout;
  /** The path of the Unix socket of the disk server. */
  socket: string;
  /**
   * How long a read of the guest waits for the server, in milliseconds. The same limit applies to
   * the connection for each layer before the guest runs. The default is 60000.
   */
  timeout_ms?: number | null;
}

/** Changed reactions to lifecycle events of a VM. */
export interface LifecycleOverrides {
  /**
   * The deadline, which counts from the creation of the new VM. By default, it is as long as that
   * of the saved VM. An empty deadline removes it.
   */
  deadline?: DeadlineSpec | null;
  /** Whether the VM can be forked while it runs. */
  forkable?: boolean | null;
  /** The reaction to a panic of the guest kernel. */
  on_panic?: OnPanic | null;
  /** The reaction to a reboot of the guest. */
  on_reboot?: OnReboot | null;
  /**
   * What the process does after the VM has stopped. The default is `stay`, regardless of the saved
   * VM.
   */
  on_stop?: OnStop | null;
  /** The file for a crash dump when the guest kernel panics. */
  panic_dump?: string | null;
  /** The directory for a snapshot of the VM when the guest kernel panics. */
  panic_snapshot?: string | null;
  /** Time limit for a graceful shutdown, in milliseconds. */
  shutdown_timeout_ms?: number | null;
}

/** Reactions to lifecycle events of a VM. */
export interface LifecycleSpec {
  /**
   * The deadline at which Kiln pauses or kills the VM, unless a client extends it before. It holds
   * without any client, so it also limits a VM that nobody controls any more.
   */
  deadline?: DeadlineSpec | null;
  /**
   * Whether the VM can be forked while it runs. The seccomp filter of a forkable VM allows more
   * system calls, which a compromised process could also use.
   */
  forkable?: boolean;
  /**
   * Whether devices, such as disks and network cards, can be added and removed while the VM runs.
   * The guest then has 31 hotplug slots, and the seccomp filter allows more system calls, as with
   * `forkable`.
   */
  hotplug?: boolean;
  /**
   * The reaction to a panic of the guest kernel. Kiln learns of it if the kernel has a driver for
   * the pvpanic device.
   */
  on_panic?: OnPanic;
  /** The reaction to a reboot of the guest. */
  on_reboot?: OnReboot;
  /**
   * What the process does after the VM has stopped. The default is `exit` for `kiln run` and `stay`
   * otherwise.
   */
  on_stop?: OnStop | null;
  /**
   * The file for a crash dump when the guest kernel panics: an ELF core file for debuggers such as
   * `crash` and `drgn`. Kiln creates the file with the VM. It stays empty until the first panic,
   * and always contains the dump of the last one. The dump contains all secrets in the memory of
   * the guest.
   */
  panic_dump?: string | null;
  /**
   * The directory for a snapshot of the VM when the guest kernel panics. Kiln creates the files
   * with the VM. They stay empty until the first panic, and later panics do not replace the
   * snapshot. It contains the memory and all disks with an overlay, and can be restored like any
   * other. It cannot be combined with `panic_dump`.
   */
  panic_snapshot?: string | null;
  /**
   * Time limit for a graceful shutdown, in milliseconds. It applies when the process of the VM
   * receives a signal such as `SIGTERM`, and to `kiln stop`. The VM is then killed.
   */
  shutdown_timeout_ms?: number;
}

/** Changes to the reactions to lifecycle events. */
export interface LifecycleUpdate {
  /**
   * The new deadline, which counts from now. An empty deadline removes it. The VM can be in any
   * state. A VM that was paused at its deadline stays paused until a client resumes it.
   */
  deadline?: DeadlineSpec | null;
}

/**
 * When the memory of a snapshot is read.
 *
 * - `"lazy"`: Each page is read when the guest first accesses it, so the guest runs at once. The
 *   snapshot must not change while the VM exists.
 * - `"eager"`: All memory is read before the guest runs. The snapshot can then be removed.
 */
export type MemoryLoad =
  | "lazy"
  | "eager";

/** Changed settings of guest memory. */
export interface MemoryOverrides {
  /** The pages of the host that contain the memory. */
  huge_pages?: HugePages | null;
  /** Whether the host allocates all memory before the guest runs. */
  prefault?: boolean | null;
  /**
   * Whether other processes can receive the memory, so that vhost-user devices can be added while
   * the VM runs.
   */
  shared?: boolean | null;
  /**
   * Whether to track changes to memory from now on, so that snapshots can be incremental to the one
   * that the VM is restored from.
   */
  track_changes?: boolean | null;
}

/**
 * Where the memory of a snapshot is read from.
 *
 * - `"file"`: The file `memory` in the directories of the snapshot and its parents.
 * - `"server"`: A program that implements the memory server protocol. The snapshot directory then
 *   needs only the file `state`.
 */
export type MemorySource =
  | "file"
  | "server";

/** The memory of a VM. */
export interface MemorySpec {
  /** The pages of the host that contain the memory. */
  huge_pages?: HugePages;
  /**
   * The maximum size while the VM runs. By default, the size is fixed. The difference from `size`
   * must be a multiple of the step: 2MiB for a `max` of up to 1GiB, and more for a larger one, such
   * as 8MiB for 4GiB. The guest needs a virtio-mem driver.
   */
  max?: string;
  /**
   * Whether the host allocates all memory before the guest starts. By default, it allocates each
   * page at the first use. A restore then reads all memory before the guest runs.
   */
  prefault?: boolean;
  /**
   * Whether other processes can receive the memory, so that vhost-user devices can be added while
   * the VM runs. The memory of a VM with such devices in `vhost_user` is always shared. Shared
   * memory has no transparent huge pages, and a restore reads all of it before the guest runs.
   */
  shared?: boolean;
  /**
   * The size at boot, a multiple of 4KiB. With a `max`, the size can be changed while the VM runs,
   * but not to less than the size at boot.
   */
  size?: string;
  /**
   * Whether to track changes to memory from the first snapshot or restore on, so that later
   * snapshots can be incremental. Tracking makes the guest slower. The back ends of vhost-user
   * devices must then be able to log their writes.
   */
  track_changes?: boolean;
}

/**
 * Whether all memory of the guest is present.
 *
 * - `"resident"`: All memory is present, and the VM does not depend on a snapshot.
 * - `"mapped"`: All memory is present, but pages that the guest has not written to are mapped from
 *   the snapshot files, which must not change.
 * - `"restoring"`: Some memory has not been loaded yet from the snapshot files or the memory
 *   server.
 */
export type MemoryState =
  | "resident"
  | "mapped"
  | "restoring";

/** Changes to the memory of a VM. */
export interface MemoryUpdate {
  /**
   * The new target size, from the size at boot up to `max` in the spec. The change is asynchronous,
   * and the guest keeps memory that it cannot free.
   */
  size?: string;
}

/** A request to merge the layers of a disk that its spec does not contain. */
export interface MergeUnlistedLayers {
  /** An empty regular file for the merged layer, open for writing. */
  file: PassedFile;
}

/**
 * A request to migrate a VM. The client connects to the destination first, with the request
 * `receiveVm`, and sends the open connection with this request.
 */
export interface MigrateVm {
  /** The connection to the destination: a stream socket. */
  connection: PassedFile;
  /**
   * The IDs of the disks whose persistent `overlay` is copied to the destination, which creates the
   * file. The overlays of all other disks must be on storage that both hosts share. A
   * `temporary_overlay` is always copied. This field is new in version 1.4 of the API. An earlier
   * process refuses a request with this field.
   */
  copy_overlays?: string[];
  /**
   * The maximum pause of the guest for the transfer of the memory and the copied overlays that
   * remain at the end, in milliseconds. Kiln estimates the pause from the speed of the transfer
   * until then. If it would be longer, the migration fails and the guest continues to run. The
   * default is 300.
   */
  max_pause_ms?: number | null;
}

/**
 * The host side of a network card.
 *
 * - `"tap"`: An existing tap device.
 * - `"automatic"`: A network that Kiln creates, and removes with the VM. The guest can reach
 *   whatever the host can, but no other VM in such a network. Only the host can reach the guest.
 * - `"user"`: A userspace network stack, `passt`, or `gvproxy` on macOS. Kiln starts it, and it
 *   ends with the VM. On Linux, it can also already run at `socket`. It requires no privileges. The
 *   host reaches only the published `ports` of the guest.
 */
export type NetworkBackend =
  | "tap"
  | "automatic"
  | "user";

/** The changed host side of a network card. */
export interface NetworkOverrides {
  /**
   * The kind of network. The default is `tap` if only `tap` is given, and `user` if only `socket`
   * is given.
   */
  backend?: NetworkBackend | null;
  /** The published ports of a `user` network, replacing all previous ones. */
  ports?: string[] | null;
  /** The name of the entry of `rate_limits` that the card shares with other devices. */
  rate_limit_group?: string | null;
  /** The destinations that the guest may reach. */
  reach?: string[] | null;
  /** The rate limit for frames to the guest. An empty limit removes it. */
  receive_rate_limit?: RateLimitSpec | null;
  /** The rate limit for frames from the guest. An empty limit removes it. */
  send_rate_limit?: RateLimitSpec | null;
  /**
   * The Unix socket of a running `passt`, for the backend `user`. It replaces the published ports.
   * With `backend = "user"` and without a socket, Kiln starts `passt`.
   */
  socket?: string | null;
  /** The name of the tap device. Its MTU must be the same as before. */
  tap?: string | null;
  /**
   * Whether the host kernel serves the queues, with vhost-net. A new `backend` other than `tap`
   * disables it.
   */
  vhost?: boolean | null;
}

/** A network card. */
export interface NetworkSpec {
  /** The host side of the card. */
  backend?: NetworkBackend;
  /** The ID of the card. The default is `net0` for the first card. */
  id?: string | null;
  /** The MAC address of the card. The default is a generated address. */
  mac?: string;
  /**
   * The ports of the host that forward to the guest, if the backend is `user`. `8080:80` forwards
   * port 8080 of the host's loopback address to port 80 of the guest. `0.0.0.0:8080:80` accepts
   * connections on every IPv4 address of the host, and on macOS also on every IPv6 address.
   * `udp:5353:53` forwards UDP. Not available together with `socket`, because the program at the
   * socket publishes the ports.
   */
  ports?: string[];
  /**
   * The number of queue pairs, each with a queue for either direction. With several pairs, the
   * vCPUs of the guest send and receive in parallel, and the threads of `io.workers` serve them.
   * Linux uses at most one for each vCPU. Not available for the backend `user`, and a device of the
   * backend `tap` must have the flag `multi_queue`. All pairs share the rate limits.
   */
  queues?: number;
  /**
   * The name of the entry of `rate_limits` that the card shares with other devices, for both
   * directions together. That limit applies in addition to those of the card.
   */
  rate_limit_group?: string | null;
  /**
   * The destinations that the guest may reach. Not available for the backend `tap`. An empty list
   * allows none, and without a list the guest can reach everything. `internet` allows all addresses
   * outside private networks, `dns` the name server that Kiln gives to the guest, which `internet`
   * includes. `github.com` and `*.github.com` allow the public addresses of a domain name and of
   * its subdomains, and looking them up. Any other entry is an address or a network, such as
   * `10.0.0.0/8`. A protocol and ports can restrict an entry, as in `tcp:10.0.0.5:5432`. The guest
   * can always answer the host. The list can be changed while the VM runs.
   */
  reach?: string[] | null;
  /** The rate limit for frames to the guest. The host drops frames if too many are waiting. */
  receive_rate_limit?: RateLimitSpec | null;
  /** The rate limit for frames from the guest. Frames over the limit wait in the guest's queue. */
  send_rate_limit?: RateLimitSpec | null;
  /**
   * The Unix socket of a running `passt` or of another program with the same protocol, if the
   * backend is `user`. Kiln connects to it once for each start of the VM. The default is a new
   * `passt` process, which Kiln starts. A socket requires Linux.
   */
  socket?: string | null;
  /** The name of the tap device, if the backend is `tap`. */
  tap?: string | null;
  /**
   * Whether the host kernel serves the queues, with vhost-net. Round trips then take less time, and
   * the guest sends faster over TCP, but transfers fewer small packets per second. Requires
   * `/dev/vhost-net` and the backend `tap`. Not available together with rate limits for the card,
   * `metadata` or `memory.max`.
   */
  vhost?: boolean;
}

/** Changes to a network card. */
export interface NetworkUpdate {
  /**
   * The new list of destinations that the guest may reach, if Kiln created the network. The list
   * also applies to existing connections. `["everything"]` removes the restriction.
   */
  reach?: string[] | null;
  /** The new rate limit for frames to the guest. An empty limit removes it. */
  receive_rate_limit?: RateLimitSpec | null;
  /** The new rate limit for frames from the guest. An empty limit removes it. */
  send_rate_limit?: RateLimitSpec | null;
}

/** The name and the resources of a child. */
export interface NewChild {
  /**
   * The overlays of the child, keyed by disk ID: one for each disk of the parent with an overlay.
   */
  disks?: Record<string, NewOverlay>;
  /**
   * How much of the newest output to keep, if the standard output is a file. Older output is
   * replaced by a hole. Without this, the file keeps all output.
   */
  keep?: string;
  /**
   * The listening Unix socket on which the child serves its API. A client can connect at once, and
   * receives a response when the child is ready. The creator of the socket has to remove it.
   */
  listener: PassedFile;
  /** The metadata document of the child. The default is that of the parent. */
  metadata?: Record<string, unknown> | null;
  /** The name of the child. */
  name: string;
  /**
   * The networks of the child, keyed by the ID of the network card: one for each card of the
   * parent.
   */
  networks?: Record<string, NewNetwork>;
  /**
   * The standard error of the child's process, which receives Kiln's log. The default is that of
   * the parent.
   */
  stderr?: PassedFile | null;
  /** The standard input of the child's process. The default is that of the parent. */
  stdin?: PassedFile | null;
  /**
   * The standard output of the child's process, which receives the console output of the guest if
   * the parent has a console. The default is that of the parent.
   */
  stdout?: PassedFile | null;
  /** The vsock device of the child, if the parent has one. */
  vsock?: NewVsock | null;
}

/**
 * The network of a child's network card. The guest keeps its addresses, so this must be a different
 * network from that of the parent.
 */
export interface NewNetwork {
  /** The address at which the host reaches the guest. */
  address?: string | null;
  /**
   * An open tap device with a 12-byte header before each frame. If the backend of the parent's card
   * is `user` and `tap` is absent, this is a stream socket connected to passt, where the length of
   * each frame precedes it as a 32-bit big-endian number.
   */
  device: PassedFile;
  /** The MTU of the network in bytes, which must be that of the parent's network. */
  mtu: number;
  /** The files of the other queues of the tap device, if the parent's card has several `queues`. */
  other_queues?: PassedFile[];
  /** The ports of the host that passt forwards to the guest. */
  ports?: string[];
  /**
   * A file that the child keeps open for as long as it has the network, such as the netlink socket
   * that owns the host's packet filter rules.
   */
  rules?: PassedFile | null;
  /**
   * The name of the tap device, if the VM can open the device again when it restarts. Without this,
   * the network is treated like one that Kiln created, and uses the same addresses.
   */
  tap?: string | null;
  /**
   * Open files of `/dev/vhost-net`, one for each of the `queues`, if the card of the parent has
   * `vhost`. No other process may use them, and the client must close them after the request.
   * Without them, Kiln serves the card of the child itself, and its `vhost` is `false`.
   */
  vhost?: PassedFile[];
}

/**
 * A new overlay, which receives all further writes of the guest. Either `overlay` or
 * `temporary_overlay` is set, as in the spec of a disk.
 */
export interface NewOverlay {
  /** The absolute path of the overlay. */
  overlay?: string | null;
  /** The same file, opened separately and read-only. */
  readable: PassedFile;
  /** The absolute path of the directory on whose file system the unnamed overlay is. */
  temporary_overlay?: string | null;
  /** The empty overlay file, open for reading and writing. */
  writable: PassedFile;
}

/** The vsock device of a child. */
export interface NewVsock {
  /** The CID of the guest. The default is a random one. */
  cid?: number | null;
  /** The listening Unix socket for connections to the guest. */
  listener: PassedFile;
  /** The absolute path of this socket. The creator of the socket has to remove it. */
  socket: string;
}

/**
 * The action if a read exceeds the timeout of a disk server.
 *
 * - `"fail"`: The read fails with an I/O error. Many file systems become read-only in this case.
 * - `"stop"`: The VM stops. The guest never sees an error.
 */
export type OnDiskTimeout =
  | "fail"
  | "stop";

/**
 * The reaction to a panic of the guest kernel.
 *
 * - `"continue"`: The guest continues. Its kernel can save a crash dump, and then reboots or halts.
 *   The VM of a halted guest keeps running.
 * - `"stop"`: The VM stops at once.
 */
export type OnPanic =
  | "continue"
  | "stop";

/**
 * The reaction to a reboot of the guest.
 *
 * - `"stop"`: The VM stops. By default, a kernel panic also causes a reboot.
 * - `"restart"`: The VM continues to run, and the guest boots again.
 */
export type OnReboot =
  | "stop"
  | "restart";

/**
 * What the process of a VM does after the VM has stopped, for any reason.
 *
 * - `"exit"`: The process exits. Its exit code and last message give the reason.
 * - `"stay"`: The process continues to serve the API, which gives the reason, until the VM is
 *   deleted.
 */
export type OnStop =
  | "exit"
  | "stay";

/** The open files of an overlay. An empty file is a new overlay. */
export interface OverlayFiles {
  /** The same file, opened separately and read-only. */
  readable: PassedFile;
  /** The overlay file, open for reading and writing. */
  writable: PassedFile;
}

/** A file sent with the request, by `SCM_RIGHTS` on the Unix socket. */
export interface PassedFile {
  /** The index of the file among those sent, starting at 0. */
  fd: number;
}

/** The changed host side of a pmem device. */
export interface PmemOverrides {
  /**
   * The path of the image or block device. Its size and contents must be the same as at the time of
   * the snapshot.
   */
  path?: string | null;
  /** The rate limit for syncs of the image. An empty limit removes it. */
  rate_limit?: RateLimitSpec | null;
}

/**
 * An image file or block device that the guest accesses as persistent memory, without a copy in its
 * own page cache if it mounts the file system with `dax`.
 */
export interface PmemSpec {
  /** The ID of the device. The default is `pmem0` for the first device. */
  id?: string | null;
  /**
   * The path of the raw image or block device. If it is writable, its size must be a multiple of 2
   * MiB.
   */
  path: string;
  /**
   * The rate limit for syncs of the image: only `operations` and `operations_burst`. Reads and
   * writes cannot be limited, because the guest accesses the memory directly.
   */
  rate_limit?: RateLimitSpec | null;
  /**
   * Whether the guest can only read. Any number of VMs can then use the same image, and share its
   * pages in the memory of the host. A writable image belongs to one VM.
   */
  read_only?: boolean;
}

/** Changes to a pmem device. */
export interface PmemUpdate {
  /**
   * The new rate limit for syncs of the image: only `operations` and `operations_burst`. An empty
   * limit removes it.
   */
  rate_limit?: RateLimitSpec | null;
}

/** The cause of an error, and how to fix it. */
export interface Problem {
  /** The error code, such as `KILN-E0201`. A code never changes its meaning. */
  code: string;
  /** What failed, and why. */
  detail: string;
  /**
   * How to fix this instance of the error, if there is more to say than in the documentation of the
   * code.
   */
  fix?: string | null;
  /** The invalid field of the request, as a JSON Pointer. */
  pointer?: string | null;
  /** The HTTP status. */
  status: number;
  /** A short description of the code. */
  title: string;
  /** The URL of the documentation of the code. */
  type: string;
}

/** A rate limit for a device or a group of devices. Requests over the limit wait. */
export interface RateLimitSpec {
  /** The number of bytes per second. The default is unlimited. */
  bandwidth?: string;
  /**
   * The number of bytes allowed at once after a period below the limit. The default is the amount
   * for 100 ms.
   */
  bandwidth_burst?: string;
  /**
   * The number of disk requests or network frames per second, of any size. The default is
   * unlimited.
   */
  operations?: number | null;
  /**
   * The number of operations allowed at once after a period below the limit. The default is the
   * amount for 100 ms.
   */
  operations_burst?: number | null;
}

/** A request to receive a VM from another process. */
export interface ReceiveVm {
  /** Changes of the host resources in the spec of the VM, such as the paths of its sockets. */
  overrides?: SpecOverrides;
}

/** The result of reclaiming the free memory of a guest. */
export interface ReclaimedMemory {
  /**
   * The amount of host memory that was freed. It excludes free memory that the guest has never
   * used. For a restored VM, it can include pages of the snapshot in the host's page cache, which
   * remain there.
   */
  size: string;
}

/** A request to record the working set of a restored VM. */
export interface RecordWorkingSet {
  /** The empty file that becomes `working-set` in the directory of the snapshot. */
  file: PassedFile;
  /**
   * The `id` of the snapshot that the VM was restored from, which must not have had a working set
   * then.
   */
  snapshot: string;
}

/**
 * The clocks of a guest after a restore.
 *
 * - `"catch-up"`: The time since the snapshot has passed, as if the guest had been paused. The wall
 *   clock is correct, and due timers expire at once. On aarch64, at most 10 seconds pass, and the
 *   wall clock is behind by the rest.
 * - `"continue"`: No time has passed. Timers have the same time left as before, and the wall clock
 *   is behind until something in the guest sets it.
 */
export type SavedClock =
  | "catch-up"
  | "continue";

/** How to load the memory of a snapshot. */
export interface SavedMemory {
  /** When the memory is read. */
  load?: MemoryLoad;
  /**
   * The absolute path of the Unix socket of the memory server, if `source` is `server`. `/dev/fd/N`
   * is an open connection to the server that the client sends with the request.
   */
  socket?: string | null;
  /** Where the memory is read from. */
  source?: MemorySource;
  /**
   * How long the guest waits for a response of the memory server, in milliseconds, before the VM
   * ends. The default is 60000.
   */
  timeout_ms?: number | null;
}

/** The snapshot to restore a VM from. */
export interface SavedVm {
  /** The clocks of the guest when it first runs. */
  clock?: SavedClock;
  /**
   * The disk server that provides the files of the disks on demand while the guest runs. The
   * directories of the snapshot and its parents then need not contain these files. The file of the
   * disk `root` in the snapshot `ID` is the image `ID/disk-root`. The images become `layers` in the
   * spec of the VM, whose `layer_server` is this server.
   */
  disk_server?: LayerServerSpec | null;
  /**
   * Open files in place of files of the snapshots, for example if the user of the VM process cannot
   * read these. Each key is the absolute path of a file in `path` or in one of the `parents`, such
   * as `/snapshots/web/memory`. Each value is `/dev/fd/N`, a regular file that the client has
   * opened for reading only and sends with the request. All other files of the snapshots are opened
   * by their paths.
   */
  files?: Record<string, string>;
  /** How to load the memory. */
  memory?: SavedMemory;
  /** Host resources that differ from those of the saved VM. All paths are absolute. */
  overrides?: SpecOverrides;
  /**
   * The absolute paths of the snapshots that an incremental snapshot builds on, up to a full one,
   * in any order. `/dev/fd/N` is an open directory that the client sends with the request.
   * Additional snapshots in the list are ignored.
   */
  parents?: string[];
  /**
   * The absolute path of the snapshot directory. It can also be the path of a regular file or a
   * named pipe with a snapshot stream. `/dev/fd/N` is an open directory or stream that the client
   * sends with the request. A stream is read to its end before the VM exists, so `memory.load` has
   * no effect.
   */
  path: string;
}

/**
 * The destination of a serial port's output.
 *
 * - `"terminal"`: The standard output of Kiln. Its standard input is the input of the serial port.
 * - `"file"`: A file.
 * - `"fifo"`: A FIFO, which is created if it does not exist. The guest never waits for a reader:
 *   the oldest unread output is dropped.
 * - `"none"`: No destination.
 */
export type SerialOutput =
  | "terminal"
  | "file"
  | "fifo"
  | "none";

/**
 * The changed destination of a serial port's output. An `output` replaces all settings of the saved
 * VM.
 */
export interface SerialOverrides {
  /** How much of the newest output a file keeps. */
  keep?: string;
  /** The destination of the guest's output. */
  output?: SerialOutput | null;
  /** The path of the file or FIFO. */
  path?: string | null;
  /** The rate limit of the guest's output. */
  rate_limit?: RateLimitSpec | null;
}

/** The serial port of a VM. */
export interface SerialSpec {
  /**
   * How much of the newest output a file keeps. The default is all output, except for the log of a
   * background VM, which keeps 4 MiB.
   */
  keep?: string;
  /** The destination of the guest's output. */
  output?: SerialOutput;
  /** The path of the file or FIFO, if `output` is `file` or `fifo`. */
  path?: string | null;
  /**
   * The rate limit of the guest's output, of which only `bandwidth` applies. The guest never waits:
   * the oldest output over the limit is dropped.
   */
  rate_limit?: RateLimitSpec | null;
}

/** Changes to the serial port. */
export interface SerialUpdate {
  /** The new rate limit of the guest's output. An empty limit removes it. */
  rate_limit?: RateLimitSpec | null;
}

/** The host side of a shared directory. */
export interface ShareOverrides {
  /**
   * The directory on the host. The guest expects the files that it has open to exist here under the
   * same names.
   */
  path?: string | null;
}

/** A host directory that the guest can mount over virtio-fs. */
export interface ShareSpec {
  /**
   * Whether the guest can use extended attributes, for example for file capabilities or an overlay
   * file system. The guest then sends more requests, which makes writes to many small files slower.
   */
  extended_attributes?: boolean;
  /** The directory on the host. Forks and restored VMs share the same directory, not a copy. */
  path: string;
  /** Whether the guest can only read the files. */
  read_only?: boolean;
  /**
   * The name by which the guest mounts the directory, as in `mount -t virtiofs share0 /mnt`: at
   * most 36 letters, digits, `-`, `_` and `.`. The default is `share0` for the first share.
   */
  tag?: string | null;
}

/** A completed snapshot. */
export interface Snapshot {
  /** The architecture of the guest. */
  architecture: string;
  /** The time of creation, in UTC, in the format of RFC 3339. */
  created: string;
  /** The IDs of the disks in the snapshot. */
  disks?: string[];
  /** The unique ID of the snapshot. */
  id: string;
  /** The version of Kiln that wrote the snapshot. */
  kiln: string;
  /**
   * The length of the guest memory in the snapshot. For a VM with a `memory.max`, it includes the
   * range for more memory, which is a multiple of 2GiB. It can therefore exceed the maximum, but
   * the unused part takes no disk space.
   */
  memory_size: string;
  /** The ID of the parent, if the snapshot is incremental. */
  parent?: string | null;
}

/** The supported versions of the snapshot format. */
export interface SnapshotFormats {
  /** The versions that this Kiln reads. */
  reads: number[];
  /** The version that this Kiln writes. */
  writes: number;
}

/**
 * Host resources that differ from those of the saved VM. The fields are those of the spec whose
 * change is invisible to the guest. Devices are keyed by ID.
 */
export interface SpecOverrides {
  /** The balloon. */
  balloon?: BalloonOverrides | null;
  /** The boot images for when the VM starts again. */
  boot?: BootOverrides;
  /** The disks, keyed by ID. */
  disks?: Record<string, DiskOverrides>;
  /** The I/O threads. */
  io?: IoOverrides;
  /** The reactions to lifecycle events of the VM. */
  lifecycle?: LifecycleOverrides;
  /** The settings of guest memory. */
  memory?: MemoryOverrides;
  /** The metadata document, replacing that of the saved VM. */
  metadata?: Record<string, unknown> | null;
  /** The name of the VM. */
  name?: string | null;
  /** The network cards, keyed by ID. */
  networks?: Record<string, NetworkOverrides>;
  /** The pmem devices, keyed by ID. */
  pmem?: Record<string, PmemOverrides>;
  /**
   * Shared rate limits, keyed by name. They are added to those of the saved VM, or replace the ones
   * with the same name. An empty limit limits nothing.
   */
  rate_limits?: Record<string, RateLimitSpec>;
  /** The serial port. */
  serial?: SerialOverrides;
  /** The shared host directories, keyed by tag. */
  shares?: Record<string, ShareOverrides>;
  /** The vhost-user devices, keyed by ID. */
  vhost_user?: Record<string, VhostUserOverrides>;
  /** The vsock device. */
  vsock?: VsockOverrides | null;
}

/** How a VM stopped. */
export interface Stop {
  /**
   * The exit code of the program, if the VM was started from a container image and its program has
   * ended. For a program that a signal terminated, it is 128 plus the number of the signal.
   */
  exit_code?: number | null;
  /** The error, if there was one. */
  problem?: Problem | null;
  /** The reason. */
  reason: StopReason;
}

/**
 * Why a VM stopped.
 *
 * - `"powered-off"`: The guest powered off.
 * - `"rebooted"`: The guest rebooted.
 * - `"crashed"`: The guest crashed.
 * - `"killed"`: A client or a signal killed the VM.
 * - `"failed"`: Kiln or the host failed.
 * - `"migrated"`: The VM was migrated to another process, which continues to run it.
 * - `"deadline"`: The deadline of the VM passed, and its action is `stop`.
 */
export type StopReason =
  | "powered-off"
  | "rebooted"
  | "crashed"
  | "killed"
  | "failed"
  | "migrated"
  | "deadline";

/** A crash dump that is written to a pipe or a socket, or sent as the response. */
export interface StreamedDump {
  /**
   * The position of the open file among those sent with the request. The first is 0. It is a pipe,
   * a stream socket or a regular file. Without this, the response is the dump, which also works
   * over a network. An interrupted dump is shorter than the segments in its header.
   */
  fd?: number | null;
}

/**
 * A snapshot that is written to one open file, or sent as the response. The VM is paused until the
 * file or the client has accepted all of the snapshot.
 */
export interface StreamedSnapshot {
  /**
   * The IDs of the disks in the snapshot. A disk with an `overlay` can be included, and one with a
   * `temporary_overlay` must be.
   */
  disks?: string[];
  /**
   * The position of the open file among those sent with the request. The first is 0. It is a pipe,
   * a stream socket or a regular file. Without this, the response is the stream, which also works
   * over a network. It is complete only if it has the `end` record of the format.
   */
  fd?: number | null;
  /**
   * The `id` of the parent, if the snapshot is incremental. The conditions are those for
   * `incremental.parent`.
   */
  parent?: string | null;
}

/**
 * Changes to a running VM. The fields are those of the spec, which has the new values from then on,
 * except the size of a disk. Absent fields remain unchanged.
 */
export interface UpdateVm {
  /** The balloon. */
  balloon?: BalloonOverrides | null;
  /** The vCPUs. */
  cpu?: CpuUpdate | null;
  /** The disks, keyed by ID. */
  disks?: Record<string, DiskUpdate>;
  /** The reactions to lifecycle events. */
  lifecycle?: LifecycleUpdate | null;
  /** The memory. */
  memory?: MemoryUpdate | null;
  /**
   * The new metadata document, which replaces the previous one. The spec must have had `metadata`
   * when the VM was created, which can have been empty.
   */
  metadata?: Record<string, unknown> | null;
  /** The network cards, keyed by ID. */
  networks?: Record<string, NetworkUpdate>;
  /** The pmem devices, keyed by ID. */
  pmem?: Record<string, PmemUpdate>;
  /** The shared rate limits, keyed by name. */
  rate_limits?: Record<string, RateLimitSpec>;
  /** The serial port. */
  serial?: SerialUpdate | null;
}

/** A request to replace the lowest layers of a disk with one merged layer. */
export interface UseMergedLayer {
  /**
   * The number of layers in the file, counted from the lowest one: first those in the `layers` of
   * the disk, and then those that `mergeUnlistedLayers` has merged.
   */
  count: number;
  /** The merged layer, open for reading only. */
  layer: PassedFile;
  /** The absolute path of the merged layer, for the spec of the VM. */
  path: string;
}

/** The version and the capabilities of a Kiln process. */
export interface Version {
  /**
   * The version of the API. The major number is that in the paths, and the minor number increases
   * with each addition.
   */
  api: string;
  /** The features that VMs can use on this host. Empty if the host cannot run VMs. */
  features: string[];
  /**
   * The ID that the option `--launch-id` gave to this process. A client that starts a process
   * recognises it by this ID. Another process can serve at the same socket instead.
   */
  launch_id?: string | null;
  /** The supported versions of the memory server protocol. */
  memory_protocol?: number[];
  /** The supported versions of the snapshot format. */
  snapshot_format: SnapshotFormats;
  /** The version of Kiln. */
  version: string;
}

/** The host side of a vhost-user device. */
export interface VhostUserOverrides {
  /**
   * The path of the Unix socket on which the back end listens. The back end must provide the same
   * device as at the time of the snapshot.
   */
  socket?: string | null;
}

/**
 * A virtio device that another process implements, the back end. Kiln connects to it over the
 * vhost-user protocol. The back end has access to the whole memory of the guest.
 */
export interface VhostUserSpec {
  /** The ID of the device. The default is `vhost0` for the first device. */
  id?: string | null;
  /** The MAC address of a device of the type `network`. The default is a generated address. */
  mac?: string;
  /** The maximum number of descriptors in each queue: a power of two from 16 to 1024. */
  queue_size?: number;
  /**
   * The number of queues, including those that are not for requests. The default is the minimum for
   * the type. Only `block`, `network`, `file-system` and `scsi` support more. A `network` device
   * has two queues for each queue pair. Its control queue, which Kiln serves, is not included.
   */
  queues?: number | null;
  /**
   * The path of the Unix socket on which the back end listens. The back end must be running before
   * the VM is created or the device is added, and can be restarted while the VM runs.
   */
  socket: string;
  /** The device type. */
  type: VhostUserType;
}

/**
 * The type of a virtio device that another process implements.
 *
 * - `"block"`: A disk, such as one of SPDK or `qemu-storage-daemon`.
 * - `"network"`: A network card, such as one of `passt`, DPDK or Open vSwitch.
 * - `"file-system"`: A file system, such as one of `virtiofsd`.
 * - `"scsi"`: A SCSI host bus adapter.
 * - `"entropy"`: An entropy source.
 * - `"console"`: A console.
 * - `"sound"`: A sound card.
 * - `"i2c"`: An I2C adapter.
 * - `"gpio"`: A GPIO controller.
 */
export type VhostUserType =
  | "block"
  | "network"
  | "file-system"
  | "scsi"
  | "entropy"
  | "console"
  | "sound"
  | "i2c"
  | "gpio";

/** A VM. */
export interface Vm {
  /**
   * The addresses at which the host reaches the guest, keyed by the ID of the network card. Only
   * networks created by Kiln have one. The guest itself has a different address.
   */
  addresses?: Record<string, string>;
  /** The vCPUs of the guest. Absent if the VM is stopped. */
  cpu?: VmCpu | null;
  /** The deadline of the VM, if it has one. */
  deadline?: VmDeadline | null;
  /** The disks, keyed by ID. */
  disks?: Record<string, VmDisk>;
  /**
   * The removed disks whose overlays lack writes that the guest had not flushed, because the host
   * could not write them. Each ID has the error. A disk is no longer included after a device with
   * its ID was added.
   */
  lost_writes?: Record<string, Problem>;
  /** The memory of the guest. Absent if the VM is stopped. */
  memory?: VmMemory | null;
  /** The name of the VM. */
  name: string;
  /**
   * Whether the guest kernel has panicked since its boot. A panicked guest can still run, for
   * example to save a crash dump, or stay halted. False if the VM is stopped, because `stop` then
   * contains the cause.
   */
  panicked?: boolean;
  /** The process that runs the VM. */
  process: HostProcess;
  /** The spec, with all defaults filled in. */
  spec: VmSpec;
  /** The state of the VM. */
  state: VmState;
  /** How the VM stopped. Present only if it is stopped. */
  stop?: Stop | null;
}

/** The current state of a guest's vCPUs. */
export interface VmCpu {
  /**
   * The number of vCPUs that the guest may use. It exceeds that in the spec until the guest has
   * released the other vCPUs.
   */
  count: number;
}

/** The current state of the deadline of a VM. */
export interface VmDeadline {
  /**
   * The remaining time in milliseconds. If it is zero, the deadline has passed, and the VM cannot
   * run until a client extends or removes the deadline.
   */
  time_left_ms: number;
}

/** The current state of a disk. */
export interface VmDisk {
  /** The current size of the disk. */
  size: string;
}

/** The VMs of a Kiln process. */
export interface VmList {
  /** The VMs. */
  vms: Vm[];
}

/** The current state of a guest's memory. */
export interface VmMemory {
  /** The amount of memory that has not been loaded yet, if any. */
  missing?: string;
  /**
   * The current memory size. It differs from that in the spec until the guest has completed a
   * resize.
   */
  size?: string;
  /** Whether all memory is present, and what the VM depends on. */
  state: MemoryState;
}

/** The description of a virtual machine. */
export interface VmSpec {
  /**
   * The balloon, through which the guest returns memory to the host. Without it, the guest returns
   * none.
   */
  balloon?: BalloonSpec | null;
  /** The boot images and the kernel command line. */
  boot?: BootSpec;
  /** The vCPUs. */
  cpu?: CpuSpec;
  /** The disks. The first is `/dev/vda` in Linux. */
  disks?: DiskSpec[];
  /** The PCI devices of the host that the guest uses with its own drivers. */
  host_devices?: HostDeviceSpec[];
  /** The I/O threads. */
  io?: IoSpec;
  /** The reactions to lifecycle events of the VM. */
  lifecycle?: LifecycleSpec;
  /** The memory. */
  memory?: MemorySpec;
  /**
   * The document that the guest can read over HTTP at 169.254.169.254: any JSON object of at most
   * 64 KiB. It can be empty, and be set while the VM runs. Without this, Kiln serves nothing at
   * that address.
   */
  metadata?: Record<string, unknown> | null;
  /**
   * The name of the VM: at most 63 letters, digits, `-`, `_` and `.`. The default is a generated
   * name.
   */
  name?: string | null;
  /** The network cards. */
  networks?: NetworkSpec[];
  /** The images that the guest accesses as persistent memory, over virtio-pmem. */
  pmem?: PmemSpec[];
  /** Shared rate limits, keyed by the name that devices give in `rate_limit_group`. */
  rate_limits?: Record<string, RateLimitSpec>;
  /** The serial port, which is the console. */
  serial?: SerialSpec;
  /** The shared host directories, which the guest mounts over virtio-fs. */
  shares?: ShareSpec[];
  /** The virtio devices that other processes implement, over the vhost-user protocol. */
  vhost_user?: VhostUserSpec[];
  /** The vsock device, for connections between the guest and programs on the host. */
  vsock?: VsockSpec | null;
}

/**
 * The state of a VM.
 *
 * - `"created"`: The VM has not run yet.
 * - `"running"`: The VM is running.
 * - `"paused"`: The VM is paused and can be resumed.
 * - `"stopped"`: The VM has stopped.
 */
export type VmState =
  | "created"
  | "running"
  | "paused"
  | "stopped";

/** The changed host side of the vsock device. */
export interface VsockOverrides {
  /** The CID of the guest. The guest is notified of the change. */
  cid?: number | null;
  /** The host sockets that the guest can connect to, keyed by port, replacing all previous ones. */
  host_ports?: Record<string, string> | null;
  /** The path of the Unix socket for connections to the guest. */
  socket?: string | null;
}

/** A vsock device, for connections between the guest and programs on the host. */
export interface VsockSpec {
  /** The CID of the guest. */
  cid?: number;
  /** The host sockets that the guest can connect to, keyed by port. */
  host_ports?: Record<string, string>;
  /** The path of the Unix socket for connections to the guest, which Kiln creates. */
  socket?: string;
}

/** The memory that a VM has used since it was restored. */
export interface WorkingSet {
  /** The amount of memory that was only read. */
  read_size: string;
  /** The `id` of the snapshot that the VM was restored from. */
  snapshot: string;
  /** The amount of memory that was written. */
  written_size: string;
}
