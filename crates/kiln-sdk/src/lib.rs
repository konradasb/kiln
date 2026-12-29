//! Rust SDK for Kiln virtual machines.
//!
//! Each VM runs in its own `kiln` process, which serves an API on a Unix socket. A [`Client`] sends
//! requests to such a process, and [`Client::launch`] starts one.
//!
//! ```no_run
//! use std::path::Path;
//! use std::process::Command;
//!
//! use kiln_sdk::spec::{BootSpec, VmSpec};
//! use kiln_sdk::{Client, CreateVm};
//!
//! let mut kiln = Command::new("kiln");
//! let (client, mut process) = Client::launch(&mut kiln, Path::new("/run/web.sock"))?;
//!
//! let boot = BootSpec {
//!     kernel: Some("/images/vmlinux".into()),
//!     ..BootSpec::default()
//! };
//! let name = Some("web".to_owned());
//! let spec = VmSpec { name, boot, ..VmSpec::default() };
//! let vm = client.create(&CreateVm::new(spec).started())?;
//! println!("{} is {:?}", vm.name, vm.state);
//!
//! client.delete(&vm.name)?;
//! process.wait()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! With the feature `tls`, [`Client::remote`] connects to a VM on another host through `kiln
//! expose`, and [`Client::remote_with_token`] to VMs behind a gateway. [`Client::with_connector`]
//! uses any other transport.
//!
//! All functions block until the response arrives, and no async runtime is required. Several
//! threads can share a [`Client`]. Each error reported by Kiln has a [code](Error::code), so
//! programs do not need to parse error messages.
#![forbid(unsafe_code)]
#![cfg_attr(
    not(feature = "tls"),
    expect(
        rustdoc::broken_intra_doc_links,
        reason = "the documentation names functions of the feature `tls`"
    )
)]

mod back_end;
mod children;
mod client;
mod connector;
pub mod device_files;
mod disk_file;
mod disk_server;
mod endpoint;
mod error;
mod events;
mod exchange;
pub mod fork_files;
mod guest_agent;
mod launch;
mod new_networks;
mod snapshot_options;
mod timed_stream;
mod vsock;

pub use children::{
    Child, ChildNetwork, ChildState, ChildVm, ForkOptions, ForkedVms, OverlayLocation,
};
pub use client::{Client, MigrationOptions};
pub use connector::Connector;
#[cfg(feature = "tls")]
pub use endpoint::{RemoteError, TokenCredentials};
pub use error::Error;
pub use events::Events;
pub use guest_agent::{
    AgentError, CommandEvent, CommandResult, GuestAgent, GuestConnection, RunningCommand,
};
pub use kiln_agent_protocol::{
    AttachedProgram, Command as GuestCommand, Control, Ending, Reason, Refusal as AgentRefusal,
    TerminalSize,
};
pub use kiln_api::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, BalloonStatus, Change,
    CpuUpdate, CreateForks, CreateVm, DiskUpdate, Dump, Event, Feature, ForkedChild, Forks,
    GuestMemoryUse, HostProcess, LayerCounts, LifecycleUpdate, MemoryState, MemoryUpdate,
    NetworkUpdate, NewChild, NewNetwork, NewOverlay, NewVsock, OverlayFiles, PmemUpdate, Problem,
    ReclaimedMemory, SavedVm, SerialUpdate, Snapshot, SnapshotFormats, Stop, StopReason, UpdateVm,
    UseMergedLayer, Version, Vm, VmCpu, VmDeadline, VmDisk, VmMemory, VmOrigin, VmState,
    WorkingSet,
};
pub use kiln_error_codes::ErrorCode;
/// Types of the VM spec.
pub use kiln_spec as spec;
#[cfg(feature = "tls")]
pub use kiln_tls::{ClientCredentials, CredentialsError};
pub use kiln_units::{ByteSize, MacAddress};
pub use kiln_unix_socket::MAX_PASSED_FILES;
pub use launch::LaunchError;
pub use new_networks::create_networks;
pub use snapshot_options::{SnapshotDisks, SnapshotOptions};
pub use vsock::{Refusal, VsockError, connect_to_guest};
