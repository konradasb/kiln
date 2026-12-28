/**
 * Runs virtual machines with Kiln.
 *
 * Each VM has a `kiln` process of its own, which serves an API on a Unix socket. {@link launch} starts
 * a process, and a {@link Client} connects to an existing one:
 *
 * ```ts
 * import { Agent, launch } from "kiln-vmm";
 *
 * await using vmm = await launch("/run/web.sock");
 * await vmm.run({
 *   name: "web",
 *   boot: { kernel: "/images/vmlinux" },
 *   memory: { size: "512MiB" },
 *   disks: [{ path: "/images/web.ext4" }],
 *   vsock: { socket: "/run/web.vsock" },
 * });
 * // The guest runs kiln-agent.
 * const { stdout } = await new Agent("/run/web.vsock").run(["uname", "-r"]);
 * ```
 *
 * {@link Client.remote} connects to a VM on another host, which `kiln expose` serves over TLS.
 *
 * Documents such as a {@link VmSpec} have the field names of the API and of spec files.
 *
 * @packageDocumentation
 */

export {
  Agent,
  type AgentOptions,
  type CopyOutOptions,
  type RunOptions,
  type StartOptions,
  type WriteFileOptions,
} from "./agent.js";
export { Client } from "./client.js";
export type {
  ClientOptions,
  CreateOptions,
  EventsOptions,
  ForkOptions,
  MigrationOptions,
  NewAutomaticNetwork,
  RequestOptions,
  RestoreOptions,
  SnapshotOptions,
} from "./client-options.js";
export {
  Command,
  type CommandEnding,
  CommandError,
  type CommandResult,
  type TerminalSize,
} from "./command.js";
export type {
  BalloonOverrides,
  BalloonSpec,
  BalloonStatus,
  BootOverrides,
  BootSpec,
  CpuArchitecture,
  CpuLevel,
  CpuProfile,
  CpuSignature,
  CpuSpec,
  CpuUpdate,
  CpuVendor,
  DeadlineAction,
  DeadlineSpec,
  DiskFormat,
  DiskOverrides,
  DiskServerSpec,
  DiskSpec,
  DiskUpdate,
  Dump,
  Event,
  GuestMemoryUse,
  HostDeviceSpec,
  HostProcess,
  HugePages,
  IoOverrides,
  IoSpec,
  LayerCounts,
  LayerServerSpec,
  LifecycleOverrides,
  LifecycleSpec,
  LifecycleUpdate,
  MemoryLoad,
  MemoryOverrides,
  MemorySpec,
  MemoryState,
  MemoryUpdate,
  NetworkBackend,
  NetworkOverrides,
  NetworkSpec,
  NetworkUpdate,
  OnDiskTimeout,
  OnPanic,
  OnReboot,
  OnStop,
  PmemOverrides,
  PmemSpec,
  PmemUpdate,
  Problem,
  RateLimitSpec,
  ReceiveVm,
  SavedClock,
  SerialOutput,
  SerialOverrides,
  SerialSpec,
  SerialUpdate,
  ShareOverrides,
  ShareSpec,
  Snapshot,
  SnapshotFormats,
  SpecOverrides,
  Stop,
  StopReason,
  UpdateVm,
  Version,
  VhostUserOverrides,
  VhostUserSpec,
  VhostUserType,
  Vm,
  VmCpu,
  VmDeadline,
  VmDisk,
  VmMemory,
  VmSpec,
  VmState,
  VsockOverrides,
  VsockSpec,
  WorkingSet,
} from "./documents.js";
export { ErrorCode } from "./documents.js";
export {
  AccessDeniedError,
  AgentError,
  AgentTooOldError,
  BackEndError,
  ConnectionLostError,
  CopyTooLargeError,
  DiskServerError,
  GuestConnectionResetError,
  GuestFileNotFoundError,
  GuestPermissionError,
  InvalidResponseError,
  KilnError,
  LaunchError,
  NotConnectedError,
  NotPossibleRemotelyError,
  OutputTooLargeError,
  PortClosedError,
  ProblemError,
} from "./errors.js";
export type { Child, ChildNetwork, ForkedChild, Forks, Overlay } from "./forks.js";
export { connectToGuest } from "./guest.js";
export { GuestConnection } from "./guest-connection.js";
export { type Jail, pathInJail } from "./jail.js";
export { type LaunchOptions, launch, launchInJail, Process } from "./launch.js";
export type { Credentials, TokenCredentials } from "./remote.js";
export { parseSize } from "./sizes.js";
