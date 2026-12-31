//! VM spec: the single document that describes a VM.
//!
//! Spec files, command-line options, API requests and snapshots use the same types, and therefore
//! the same field names. See `docs/INTERFACE.md`. Each field has an effect: Kiln rejects unknown
//! fields instead of ignoring them.
//!
//! The validation has two stages. Parsing, for example with [`VmSpec::from_toml`], detects unknown
//! fields and invalid values. [`VmSpec::validate`] checks the relations between fields, after all
//! sources of the spec have been combined.
#![forbid(unsafe_code)]

mod balloon;
mod boot;
mod cpu;
mod deadline;
mod descriptors;
mod device_kind;
mod devices;
mod direct_io;
mod disk_format;
mod disk_server;
mod entry_limits;
mod error;
mod host_device;
mod host_resources;
mod layer_server;
mod memory;
mod metadata;
mod overrides;
mod panic_files;
mod paths;
mod pmem;
mod published_port;
mod rate_limit;
mod reader;
mod saved_clock;
mod saved_memory;
mod saved_spec;
mod schema;
mod share;
mod validation;
mod vhost_user;
mod vm;

pub use balloon::{BalloonOverrides, BalloonSpec};
pub use boot::{BootSpec, EmbeddedBoot};
pub use cpu::CpuSpec;
pub use deadline::{DeadlineAction, DeadlineSpec};
pub use descriptors::{PassedPath, descriptor_in};
pub use device_kind::DeviceKind;
pub use devices::{
    DiskFormat, DiskSpec, NetworkBackend, NetworkSpec, SerialOutput, SerialSpec, VsockSpec,
};
pub use disk_server::{DiskServerSpec, OnDiskTimeout};
pub use entry_limits::list_of_devices;
pub use error::{SpecError, pointer_step};
pub use host_device::HostDeviceSpec;
pub use host_resources::{
    HostAccess, HostResource, HostResourceKind, HostResources, HostUse, SpecPart,
};
pub use kiln_cpu_profile::{
    CpuArchitecture, CpuLevel, CpuProfile, CpuSignature, CpuVendor, MainId,
};
pub use kiln_packet_filter::Destination;
pub use layer_server::LayerServerSpec;
pub use memory::{HugePages, MemorySpec};
pub use metadata::Metadata;
pub use overrides::{
    BootOverrides, DiskOverrides, IoOverrides, LifecycleOverrides, MemoryOverrides,
    NetworkOverrides, SerialOverrides, SpecOverrides, VsockOverrides,
};
pub use pmem::{PmemOverrides, PmemSpec};
pub use published_port::{InvalidPublishedPort, PortProtocol, PublishedPort};
pub use rate_limit::RateLimitSpec;
pub use reader::{UnknownFields, read_json, read_value};
pub use saved_clock::SavedClock;
pub use saved_memory::{MemoryLoad, MemoryOrigin, MemorySource, SavedMemory};
pub use saved_spec::saved_spec;
pub use schema::size as size_schema;
pub use share::{ShareOverrides, ShareSpec};
pub use validation::check_name;
pub use vhost_user::{VhostUserOverrides, VhostUserSpec, VhostUserType};
pub use vm::{IoSpec, LifecycleSpec, OnPanic, OnReboot, OnStop, VmSpec};

#[cfg(test)]
mod tests;
