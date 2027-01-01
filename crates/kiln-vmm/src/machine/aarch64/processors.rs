//! The processors that the vCPUs of a machine present to the guest.
//!
//! The vCPUs have all features of the host processor that KVM supports, unless the spec has a CPU
//! profile. KVM is the source of their registers, which include the description of the processor.

use kiln_boot::{BootError, EntryState};
use kiln_cpu::{HostProcessor as LimitableProcessor, ProcessorDescription, ProcessorFeatures};
use kiln_hypervisor::{Hypervisor, HypervisorError, Vcpu, VcpuStart, VcpuState, counter_frequency};
use kiln_spec::CpuSpec;
use serde::{Deserialize, Serialize};

use super::addresses::INTERRUPT_CONTROLLER;
use super::caches;
use super::clocks::{self, SavedClocks};
use crate::machine::MachineError;
use crate::machine::board::Board;
use crate::machine::provisions::Groundwork;

/// The error of a machine without vCPUs.
const NO_VCPU: MachineError = MachineError::WrongState {
    problem: "there is no vCPU",
};

/// The processor of the host. Only a vCPU has its description, so this type is empty.
#[derive(Debug)]
pub(in crate::machine) struct HostProcessor {}

impl HostProcessor {
    /// Returns the processor of this host. Also reads its caches, which takes about 0.3 ms, so that
    /// a request does not have to wait if this function is called in advance.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the function for x86-64 can fail, and has the same signature"
    )]
    pub(in crate::machine) fn read(_hypervisor: &dyn Hypervisor) -> Result<Self, HypervisorError> {
        let _ = kiln_cpu_caches::of_host();
        Ok(Self {})
    }
}

/// A saved vCPU.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct SavedVcpu {
    /// The registers.
    pub(in crate::machine) state: VcpuState,
}

/// The processors of a machine, as the guest knows them.
#[derive(Default)]
pub(in crate::machine) struct GuestProcessors {
    /// The processor of all vCPUs.
    description: ProcessorDescription,
}

impl GuestProcessors {
    /// Creates the vCPUs for a new guest, without setting the entry point, and starts the interrupt
    /// controller. The first vCPU starts the others.
    ///
    /// # Errors
    ///
    /// Fails if the spec requires an unsupported feature, or if the host refuses an operation.
    pub(in crate::machine) fn create(
        _host: HostProcessor,
        board: &mut Board,
        spec: &CpuSpec,
    ) -> Result<(Vec<Box<dyn Vcpu>>, Self), MachineError> {
        if spec.performance_counters {
            let feature = "access to performance counters";
            return Err(MachineError::NotOnAarch64 { feature });
        }
        if spec.nested_virtualization {
            let feature = "nested virtualization";
            return Err(MachineError::NotOnAarch64 { feature });
        }
        if spec.hyper_v {
            let feature = "the Hyper-V interface";
            return Err(MachineError::NotOnAarch64 { feature });
        }
        let profile = spec.profile.as_ref();
        if profile.is_some_and(|profile| !kiln_cpu::offers_scalable_vectors(profile)) {
            board.vm.hide_scalable_vectors();
        }
        let vcpus = create_vcpus(board, spec.possible())?;
        if let (Some(profile), Some(first)) = (&spec.profile, vcpus.first()) {
            let host = LimitableProcessor::of_new_vcpu(&*board.vm, &**first)?;
            host.limited_to(profile)?.apply(&**first)?;
        }
        for vcpu in &vcpus {
            caches::set_types(&**vcpu, kiln_cpu_caches::of_host())?;
        }
        let first = vcpus.first().ok_or(NO_VCPU)?;
        let description = ProcessorDescription::of_new_vcpu(&**first)?;
        board.vm.start_interrupt_controller(&INTERRUPT_CONTROLLER)?;
        Ok((vcpus, Self { description }))
    }

    /// Checks that the processors support the page size of a kernel. Without this size, the kernel
    /// stops before it can print a message.
    ///
    /// # Errors
    ///
    /// Fails if they do not.
    pub(in crate::machine) fn check_entry(&self, entry: &EntryState) -> Result<(), BootError> {
        match entry.page_size() {
            Some(size) if !self.description.supports_pages_of(size) => {
                Err(BootError::UnsupportedPageSize { size })
            }
            _ => Ok(()),
        }
    }

    /// Creates the vCPUs for a saved guest, without their state, and starts the interrupt
    /// controller.
    ///
    /// # Errors
    ///
    /// Fails if this host cannot continue the guest, or refuses an operation.
    pub(in crate::machine) fn create_again(
        board: &mut Board,
        saved: &[SavedVcpu],
        _clocks: &SavedClocks,
    ) -> Result<(Vec<Box<dyn Vcpu>>, Self), MachineError> {
        if !saved.iter().any(|vcpu| vcpu.state.has_scalable_vectors()) {
            board.vm.hide_scalable_vectors();
        }
        // The spec limits the number of vCPUs, and the caller has compared it with the state.
        let vcpus = create_vcpus(board, u32::try_from(saved.len()).unwrap_or(u32::MAX))?;
        // All vCPUs have the same features. KVM would reject the registers of a guest with other
        // features, but its error does not name them.
        let saved = saved.first().ok_or(NO_VCPU)?;
        let first = vcpus.first().ok_or(NO_VCPU)?;
        let description = ProcessorDescription::of_saved_vcpu(&saved.state);
        ProcessorFeatures::of_new_vcpu(&**first)?.check(&description)?;
        // KVM requires that all vCPUs exist.
        board.vm.start_interrupt_controller(&INTERRUPT_CONTROLLER)?;
        Ok((vcpus, Self { description }))
    }

    /// Returns the processor of all vCPUs.
    pub(in crate::machine) fn description(&self) -> ProcessorDescription {
        self.description.clone()
    }

    /// Returns the size of the physical addresses of the guest in bits. KVM can offer fewer bits
    /// than the processor.
    pub(in crate::machine) fn address_bits(&self, hypervisor: &dyn Hypervisor) -> u32 {
        hypervisor
            .guest_address_bits()
            .min(self.description.address_bits())
    }

    /// Returns the frequency of the counters in Hz.
    #[expect(
        clippy::unused_self,
        reason = "the method for x86-64 has the same signature"
    )]
    pub(in crate::machine) fn counter_hz(&self) -> u64 {
        counter_frequency()
    }

    /// Returns the vCPUs with these states, by index, for a snapshot.
    #[expect(
        clippy::unused_self,
        reason = "the method for x86-64 has the same signature"
    )]
    pub(in crate::machine) fn save(&self, states: Vec<VcpuState>) -> Vec<SavedVcpu> {
        let states = states.into_iter();
        states.map(|state| SavedVcpu { state }).collect()
    }
}

/// Creates and initialises vCPUs. The first one starts the others.
fn create_vcpus(board: &mut Board, count: u32) -> Result<Vec<Box<dyn Vcpu>>, HypervisorError> {
    let vcpus = (0..count).map(|index| {
        let vcpu = board.create_vcpu(index)?;
        vcpu.initialise(match index {
            0 => VcpuStart::Running,
            _ => VcpuStart::PoweredOff,
        })?;
        Ok(vcpu)
    });
    vcpus.collect()
}

/// Checks that this host can continue saved vCPUs. On aarch64, this requires a vCPU, so
/// [`GuestProcessors::create_again`] performs the check.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the function for x86-64 can fail, and has the same signature"
)]
pub(in crate::machine) fn check_saved(
    _vcpus: &mut [SavedVcpu],
    _host: &HostProcessor,
) -> Result<(), MachineError> {
    Ok(())
}

/// Checks that this host can continue a guest with this processor, before its state is available.
///
/// # Errors
///
/// Fails if the processor of the host lacks a feature that the guest knows.
pub(in crate::machine) fn check_described(
    guest: &ProcessorDescription,
    _host: &HostProcessor,
    hypervisor: &dyn Hypervisor,
) -> Result<(), MachineError> {
    let host = LimitableProcessor::read(hypervisor)?;
    Ok(host.features().check(guest)?)
}

/// Checks that the counters of this host have this frequency. All vCPUs have the same one.
///
/// # Errors
///
/// Fails if the frequency differs.
pub(in crate::machine) fn check_counter(_vcpu: &dyn Vcpu, hz: u64) -> Result<(), MachineError> {
    clocks::check_frequency(hz)
}

/// Checks that the processor of this host can continue a saved guest, without a restore.
///
/// # Errors
///
/// Fails if the processor of the host lacks a feature that the guest knows, or if its counter has
/// another frequency.
pub(in crate::machine) fn check_host(
    saved: &[SavedVcpu],
    clocks: &SavedClocks,
    hypervisor: &dyn Hypervisor,
) -> Result<(), MachineError> {
    // All vCPUs have the same features.
    let first = saved.first().ok_or(NO_VCPU)?;
    let description = ProcessorDescription::of_saved_vcpu(&first.state);
    check_described(&description, &HostProcessor {}, hypervisor)?;
    clocks.check(u32::try_from(saved.len()).unwrap_or(u32::MAX))
}

/// Returns the size of the physical addresses of a guest in bits.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the function for x86-64 can fail, and has the same signature"
)]
pub(in crate::machine) fn guest_address_bits(
    spec: &CpuSpec,
    groundwork: &mut Groundwork,
) -> Result<u32, MachineError> {
    let host = groundwork.hypervisor.guest_address_bits();
    let profile = spec.profile.as_ref();
    let limit = profile.and_then(|profile| profile.address_bits);
    Ok(limit.map_or(host, |limit| limit.min(host)))
}
