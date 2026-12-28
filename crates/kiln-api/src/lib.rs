//! HTTP API of a VM: `OpenAPI` document, routes and server.
//!
//! A [`Server`] parses HTTP, looks up each request in a single table of routes, and calls a
//! [`VmService`]. The `OpenAPI` document is generated from the same table and the same types, so it
//! always matches the server.
//!
//! Some requests change the purpose of their connection. After a request for the console, the vsock
//! or the arrival of a migrated VM, the connection belongs to the service. After an event request,
//! the server sends events until the VM is deleted or the client disconnects.
//!
//! The server itself never blocks and starts no thread. The caller polls the files of the server
//! together with its own, and then calls [`Server::serve`].
#![forbid(unsafe_code)]

mod connection;
mod documents;
mod dumps;
mod event_log;
mod event_stream;
mod features;
mod forks;
mod http;
mod live_changes;
mod migrations;
mod new_devices;
mod openapi;
mod passed_files;
mod problem;
mod request_span;
mod routes;
mod server;
#[cfg(any(test, feature = "simulated-service"))]
mod simulated_service;
mod snapshots;
mod upgraded_connection;
mod vm_service;

pub use documents::{
    Change, CreateVm, Event, HostProcess, MemoryState, SavedVm, SnapshotFormats, Stop, StopReason,
    Version, Vm, VmCpu, VmDeadline, VmDisk, VmList, VmMemory, VmOrigin, VmState,
};
pub use dumps::{CreateDump, DUMP_CONTENT_TYPE, Dump, DumpTarget, StreamedDump};
pub use event_log::EventLog;
pub use features::Feature;
pub use forks::{CreateForks, ForkedChild, Forks, NewChild, NewNetwork, NewOverlay, NewVsock};
pub use kiln_unix_socket::ListenError;
pub use live_changes::{
    BalloonStatus, CpuUpdate, DiskUpdate, GuestMemoryUse, LifecycleUpdate, MemoryUpdate,
    NetworkUpdate, PmemUpdate, ReclaimedMemory, SerialUpdate, UpdateVm,
};
pub use migrations::{MigrateVm, MigrationTarget, ReceiveVm};
pub use new_devices::{
    AddDisk, AddHostDevice, AddNetwork, AddPmem, AddShare, AddVhostUser, LayerCounts,
    MergeUnlistedLayers, OverlayFiles, UseMergedLayer,
};
pub use openapi::document as openapi_document;
pub use passed_files::PassedFile;
use passed_files::PassedFiles;
pub use problem::Problem;
pub use server::Server;
#[cfg(any(test, feature = "simulated-service"))]
pub use simulated_service::{SavingState, SimulatedService};
pub use snapshots::{
    CreateSnapshot, Incremental, RecordWorkingSet, STREAM_CONTENT_TYPE, Saved, Snapshot,
    SnapshotFiles, SnapshotTarget, StreamTarget, StreamedSnapshot, WorkingSet,
};
pub use upgraded_connection::{
    CONSOLE_PROTOCOL, DEBUGGER_PROTOCOL, MIGRATION_PROTOCOL, UpgradedConnection, VSOCK_PROTOCOL,
};
pub use vm_service::{Action, Creation, PauseProgress, VmService};
