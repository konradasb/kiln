//! Fuzz targets for every guest-facing and client-facing input.
//!
//! Each target is a function that accepts arbitrary bytes and panics if Kiln violates an invariant.
//! Panics and integer overflows in the libraries of Kiln are also failures. The programs in
//! `fuzz_targets/` pass the functions to libFuzzer, and `cargo xtask fuzz` runs them.
//!
//! All targets except `content_server`, `disk_server`, `file_server`, `machine_state`,
//! `memory_server`, `tls_gateway` and `vhost_user` do not depend on time or on the order in which
//! threads run, so they are deterministic. An input that found a bug is added to `regressions/`,
//! and every test run repeats it.
#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]
#![expect(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "a target fails by panicking"
)]

mod api;
mod balloon;
mod block;
mod compressed_kernel;
mod content_server;
mod debugger;
mod device_session;
mod dhcp;
mod disk_images;
mod disk_server;
mod entropy;
mod file_server;
mod guest_agent;
mod kept_memory;
mod kernel;
mod machine_state;
mod memory_hotplug;
mod memory_server;
mod metadata;
mod migration;
mod network;
mod oci_image;
mod overlay;
mod packet_filter;
mod passthrough;
mod pmem;
mod reached;
mod registers;
mod registry;
mod server_starter;
mod shared_directory;
mod snapshot;
mod spec;
mod state_edit;
mod tls_gateway;
mod trace;
mod vhost_user;
mod virtqueue;
mod vsock;

use arbitrary::{Arbitrary, Unstructured};

pub use api::api;
pub use balloon::balloon;
pub use block::{block, direct_block};
pub use compressed_kernel::compressed_kernel;
pub use content_server::content_server;
pub use debugger::debugger;
pub use dhcp::dhcp;
pub use disk_images::{qcow2, vhd, vhdx, vmdk};
pub use disk_server::disk_server;
pub use entropy::entropy;
pub use file_server::file_server;
pub use guest_agent::guest_agent;
pub use kernel::kernel;
pub use machine_state::machine_state;
pub use memory_hotplug::memory_hotplug;
pub use memory_server::memory_server;
pub use metadata::metadata;
pub use migration::migration;
pub use network::network;
pub use oci_image::oci_image;
pub use overlay::overlay;
pub use packet_filter::packet_filter;
pub use passthrough::passthrough;
pub use pmem::pmem;
pub use registers::registers;
pub use registry::registry;
pub use server_starter::server_starter;
pub use shared_directory::shared_directory;
pub use snapshot::snapshot;
pub use spec::spec;
pub use tls_gateway::tls_gateway;
pub use trace::trace;
pub use vhost_user::vhost_user;
pub use virtqueue::virtqueue;
pub use vsock::vsock;

/// The actions of a target, which take the rest of the input. A `Vec` would end with a probability
/// of one half after each action, so long sequences of actions would be rare.
#[derive(Debug)]
struct Rest<T>(Vec<T>);

impl<'data, T: Arbitrary<'data>> Arbitrary<'data> for Rest<T> {
    fn arbitrary(input: &mut Unstructured<'data>) -> arbitrary::Result<Self> {
        let mut actions = Vec::new();
        while !input.is_empty() {
            actions.push(input.arbitrary()?);
        }
        Ok(Self(actions))
    }
}

/// Converts arbitrary bytes to the input of a target, or returns `None` if there are too few.
fn input<'data, T: Arbitrary<'data>>(data: &'data [u8]) -> Option<T> {
    T::arbitrary_take_rest(Unstructured::new(data)).ok()
}

#[cfg(test)]
mod tests;
