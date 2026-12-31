//! CPUID and MSR configuration of vCPUs.
//!
//! KVM returns the CPUID leaves that the host's processor and KVM support. These leaves still
//! describe the host, for example its number of cores, and lack the information that only a
//! hypervisor can add. [`guest_cpuid`] converts them into the description of a guest: one package,
//! in which each vCPU is a core. A restored guest keeps its description, and [`check`] verifies
//! that the host supports it.
//!
//! A CPU profile is applied before all other changes.
//!
//! The lab host has an Intel processor. AMD processors are tested on GitHub's runners.

mod cpuid_table;
mod extended_state;
mod feature_words;
mod features;
mod fitness;
mod host;
mod host_processor;
mod hyper_v;
mod registers;
mod topology;

use kiln_hypervisor::{CpuidLeaf, HypervisorError, Vcpu, VcpuState};
use serde::{Deserialize, Serialize};

use cpuid_table::CpuidTable;
pub use fitness::{UnfitProcessor, check};
pub use host::HostCpuid;
pub use host_processor::{HostProcessor, ProfileMismatch};

/// Settings that apply to all vCPUs of a guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CpuSettings {
    /// The maximum number of vCPUs of the guest.
    pub max_vcpus: u32,
    /// The visibility of features that a guest gets only on request.
    pub optional_features: OptionalFeatures,
}

/// The visibility of features that a guest gets only on request.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OptionalFeatures {
    /// All performance counters that KVM supports. Linux probes them during boot, and the first
    /// access can take KVM 17 ms.
    pub performance_counters: Visibility,
    /// The virtualization instructions, VMX or SVM. They expose KVM's code for nested guests to the
    /// guest.
    pub nested_virtualization: Visibility,
    /// The Hyper-V interface of KVM, for Windows guests.
    pub hyper_v: Visibility,
}

/// The visibility of a feature to a guest.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Visibility {
    /// The guest does not have the feature.
    #[default]
    Hidden,
    /// The guest has the feature if the host offers it.
    Visible,
}

/// The processor that a vCPU presents to the guest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessorDescription {
    /// The CPUID leaves.
    pub cpuid: Vec<CpuidLeaf>,
    /// The value of `IA32_ARCH_CAPABILITIES`, if the CPUID leaves declare this register.
    pub arch_capabilities: Option<u64>,
    /// The microcode revision of a new vCPU. A restored vCPU receives it with its state.
    #[serde(skip)]
    pub microcode_revision: Option<u64>,
}

impl ProcessorDescription {
    /// Creates a description from CPUID leaves and the value of `IA32_ARCH_CAPABILITIES`. The value
    /// is ignored unless the leaves declare this register.
    #[must_use]
    pub fn new(cpuid: Vec<CpuidLeaf>, arch_capabilities: Option<u64>) -> Self {
        let has_register = feature_words::has_arch_capabilities(&CpuidTable::new(&cpuid));
        Self {
            cpuid,
            arch_capabilities: arch_capabilities.filter(|_| has_register),
            microcode_revision: None,
        }
    }

    /// Returns the size of physical addresses in bits.
    #[must_use]
    pub fn address_bits(&self) -> u32 {
        host_processor::address_bits(&CpuidTable::new(&self.cpuid))
    }
}

/// Returns the CPUID leaves of the vCPU with this index.
///
/// `supported` contains the leaves that KVM supports, and `host` executes CPUID on the host. With
/// the frequency of the time stamp counter in `tsc_khz`, the guest does not have to measure it.
#[must_use]
pub fn guest_cpuid(
    supported: &[CpuidLeaf],
    host: HostCpuid,
    settings: &CpuSettings,
    vcpu_index: u32,
    tsc_khz: Option<u32>,
) -> Vec<CpuidLeaf> {
    let mut table = CpuidTable::new(supported);
    features::describe(&mut table, settings.optional_features, tsc_khz);
    topology::describe(&mut table, host, settings.max_vcpus, vcpu_index);
    table.into_leaves()
}

/// Returns the processor of a new vCPU on this host. See [`guest_cpuid`].
///
/// # Errors
///
/// Fails if the hypervisor cannot return the frequency of the time stamp counter.
pub fn describe(
    vcpu: &dyn Vcpu,
    host: &HostProcessor,
    settings: &CpuSettings,
    vcpu_index: u32,
) -> Result<ProcessorDescription, HypervisorError> {
    let tsc_khz = features::has_steady_tsc(&host.cpuid)
        .then(|| vcpu.tsc_khz())
        .transpose()?;
    let cpuid = guest_cpuid(&host.cpuid, host::cpuid, settings, vcpu_index, tsc_khz);
    Ok(ProcessorDescription {
        microcode_revision: host.microcode_revision,
        ..ProcessorDescription::new(cpuid, Some(host.arch_capabilities))
    })
}

/// Configures a new vCPU as this processor, and initialises the registers that firmware normally
/// initialises.
///
/// # Errors
///
/// Fails if the hypervisor rejects a value.
pub fn prepare(vcpu: &dyn Vcpu, processor: &ProcessorDescription) -> Result<(), HypervisorError> {
    vcpu.set_cpuid(&processor.cpuid)?;
    registers::initialise(vcpu, processor)
}

/// Adapts the saved state of a vCPU to this version of Kiln and to any host. Removes values that
/// only the previous host accepts, and adds a register that Kiln 1.0 did not save.
pub fn adapt_saved_state(state: &mut VcpuState, processor: &ProcessorDescription) {
    registers::complete_memory_types(&mut state.model);
    registers::hide_saved_counter_capabilities(state, processor);
}

#[cfg(test)]
mod tests;
