//! The hypervisor of the host.
//!
//! This is the only place that names a backend. All other code uses the traits of
//! `kiln-hypervisor`. See decision 0261.

use std::sync::Arc;

use kiln_hypervisor::{Hypervisor, HypervisorError};
use kiln_kvm::Kvm;

/// Opens the hypervisor of this host.
///
/// # Errors
///
/// Fails if the host has no hypervisor that Kiln supports, if this process may not use it, or if it
/// lacks a required feature.
pub fn open_hypervisor() -> Result<Arc<dyn Hypervisor>, HypervisorError> {
    Ok(Arc::new(Kvm::open()?))
}
