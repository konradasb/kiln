//! VM assembly and lifecycle: boot, pause, snapshot, restore and fork.
#![deny(unsafe_code)]
#![cfg(target_os = "linux")]

mod console;
mod devices;
mod disk_images;
mod disk_layers;
mod events;
mod lifecycle;
mod machine;
mod migration;
mod open_files;
mod prepared_threads;
mod regular_files;
mod snapshot;
mod vcpus;

pub use console::{AttachError, ConsoleClient, ConsoleFiles, ConsoleOutput};
pub use devices::Devices;
pub use disk_images::{ImageFileError, convert_image, inspect_image};
pub use disk_layers::{MergeError, merge_layers};
pub use events::{MachineEvent, MachineEvents};
pub use kiln_balloon::GuestStatistics;
pub use kiln_block::{DiskActivity, DiskError, ImageFormat, NewOverlay, OverlayLocation};
pub use kiln_fork::{allow_forks_with_threads, forget_children, remember_children};
pub use kiln_host_network::{HostNetwork, HostNetworkError};
pub use kiln_hypervisor::{Statistic, StatisticValue};
pub use kiln_memory::MemoryState;
pub use kiln_net::{FrameActivity, FrameStream, NetworkActivity, Tap, TapError};
pub use kiln_pmem::PmemActivity;
pub use kiln_shared_directory::ShareActivity;
pub use kiln_user_network::{UserNetworkError, connect_to_passt, start_passt, use_connection};
pub use kiln_vhost::{VhostError, VhostFile};
pub use kiln_vsock::{GuestCid, VsockActivity};
pub use lifecycle::{
    Action, ActionError, BalloonState, DebuggerClient, DebuggerError, DeviceChange, DeviceKind,
    ForkError, Forked, GuestConnectionError, GuestResourceError, HotplugError, LimitError, Limited,
    MergedLayer, MergedLayerError, MetadataError, NewSizes, PlugChange, ReachError,
    ResizeDiskError, Stop, StopReason, Vm, VmActivity, VmState, random_name,
};
pub use machine::{
    BackEndFiles, Child, ChildMain, ChildNetwork, ChildVsock, DiskFiles, Groundwork, MachineError,
    MachineState, MemoryLayout, OverlayFiles, PassedFiles, PausedMachine, PmemError, Provisions,
    RestingMachine, RestoredDisks, RestoredMemory, RunningMachine, Urgency, new_host_network,
    open_hypervisor, platform,
};
use machine::{PlannedMachine, StoppedMachine};
pub use migration::{ArrivedVm, ArrivingVm, MigrationTarget};
pub use snapshot::{
    DumpTarget, IncrementalFiles, LayerCounts, RecordError, RestoreError, Saved, SavedDump,
    SavedVm, SnapshotError, SnapshotFile, SnapshotFiles, SnapshotMergeError, SnapshotProgress,
    SnapshotTarget, StreamTarget, merge_snapshots,
};
pub use vcpus::{
    PauseProgress, PausedVcpus, RunningVcpus, VcpuActivity, VcpuEvent, VcpuEventKind,
    VcpuThreadError,
};
