//! The processors that the vCPUs of a machine present to the guest.

use kiln_boot::{BootError, EntryState};
use kiln_cpu::{CpuSettings, HostProcessor, OptionalFeatures, ProcessorDescription, Visibility};
use kiln_hypervisor::{ARCH_CAPABILITIES, CpuidLeaf, Hypervisor, Vcpu, VcpuState};
use kiln_spec::CpuSpec;
use serde::{Deserialize, Serialize};

use super::clocks::SavedClocks;
use crate::machine::MachineError;
use crate::machine::board::Board;
use crate::machine::provisions::Groundwork;

/// A saved vCPU.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(in crate::machine) struct SavedVcpu {
    /// The CPUID leaves. A guest reads them during its boot, and does not expect any change.
    cpuid: Vec<CpuidLeaf>,
    /// The registers.
    pub(in crate::machine) state: VcpuState,
}

impl SavedVcpu {
    /// Returns the CPU as the guest knows it.
    fn processor(&self) -> ProcessorDescription {
        let arch_capabilities = self.state.model_register(ARCH_CAPABILITIES);
        ProcessorDescription::new(self.cpuid.clone(), arch_capabilities)
    }
}

/// The processors of a machine, as the guest knows them.
pub(in crate::machine) struct GuestProcessors {
    /// The CPUID leaves of each vCPU.
    cpuid: Vec<Vec<CpuidLeaf>>,
    /// The value of `IA32_ARCH_CAPABILITIES`, if the guest has this register.
    arch_capabilities: Option<u64>,
    /// The TSC frequency of the vCPUs.
    pub(super) tsc_khz: u32,
}

impl GuestProcessors {
    /// Creates the vCPUs for a new guest, without setting the entry point.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support the CPU profile or nested virtualization, or refuses an
    /// operation.
    pub(in crate::machine) fn create(
        mut host: HostProcessor,
        board: &mut Board,
        spec: &CpuSpec,
    ) -> Result<(Vec<Box<dyn Vcpu>>, Self), MachineError> {
        let settings = CpuSettings {
            max_vcpus: spec.possible(),
            optional_features: OptionalFeatures {
                performance_counters: visibility(spec.performance_counters),
                nested_virtualization: visibility(spec.nested_virtualization),
                hyper_v: visibility(spec.hyper_v),
            },
        };
        if spec.nested_virtualization && !host.offers_nested_virtualization() {
            return Err(MachineError::NoNestedVirtualization);
        }
        if let Some(profile) = &spec.profile {
            host = host.limited_to(profile)?;
        }
        let mut vcpus = Vec::new();
        let mut cpuid = Vec::new();
        let mut arch_capabilities = None;
        for index in 0..spec.possible() {
            let vcpu = board.create_vcpu(index)?;
            let processor = kiln_cpu::describe(&*vcpu, &host, &settings, index)?;
            kiln_cpu::prepare(&*vcpu, &processor)?;
            vcpus.push(vcpu);
            cpuid.push(processor.cpuid);
            arch_capabilities = processor.arch_capabilities;
        }
        let first = vcpus.first().ok_or(MachineError::WrongState {
            problem: "there is no vCPU",
        })?;
        let tsc_khz = first.tsc_khz()?;
        let processors = Self {
            cpuid,
            arch_capabilities,
            tsc_khz,
        };
        Ok((vcpus, processors))
    }

    /// Checks that the processors can run a kernel. On x86-64, they can run every kernel that the
    /// boot loader accepts.
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the method for aarch64 can fail, and has the same signature"
    )]
    pub(in crate::machine) fn check_entry(&self, _entry: &EntryState) -> Result<(), BootError> {
        Ok(())
    }

    /// Creates the vCPUs for a saved guest, without their state.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation, for example a different TSC frequency.
    pub(in crate::machine) fn create_again(
        board: &mut Board,
        saved: &[SavedVcpu],
        clocks: &SavedClocks,
    ) -> Result<(Vec<Box<dyn Vcpu>>, Self), MachineError> {
        let tsc_khz = clocks.tsc_khz;
        let vcpus = (0..).zip(saved).map(|(index, saved)| {
            let mut vcpu = board.create_vcpu(index)?;
            vcpu.set_tsc_khz(tsc_khz)?;
            kiln_cpu::prepare(&*vcpu, &saved.processor())?;
            Ok(vcpu)
        });
        let vcpus = vcpus.collect::<Result<_, MachineError>>()?;
        let first = saved.first().map(SavedVcpu::processor);
        let processors = Self {
            cpuid: saved.iter().map(|vcpu| vcpu.cpuid.clone()).collect(),
            arch_capabilities: first.and_then(|processor| processor.arch_capabilities),
            tsc_khz,
        };
        Ok((vcpus, processors))
    }

    /// Returns the processor of the first vCPU. The others have the same features.
    pub(in crate::machine) fn description(&self) -> ProcessorDescription {
        let cpuid = self.cpuid.first().cloned();
        ProcessorDescription::new(cpuid.unwrap_or_default(), self.arch_capabilities)
    }

    /// Returns the size of the physical addresses of the guest in bits.
    pub(in crate::machine) fn address_bits(&self, _hypervisor: &dyn Hypervisor) -> u32 {
        self.description().address_bits()
    }

    /// Returns the frequency of the time stamp counters in Hz.
    pub(in crate::machine) fn counter_hz(&self) -> u64 {
        u64::from(self.tsc_khz).saturating_mul(1000)
    }

    /// Returns the vCPUs with these states, by index, for a snapshot.
    pub(in crate::machine) fn save(&self, states: Vec<VcpuState>) -> Vec<SavedVcpu> {
        let vcpus = self.cpuid.iter().cloned().zip(states);
        vcpus
            .map(|(cpuid, state)| SavedVcpu { cpuid, state })
            .collect()
    }
}

/// Returns the visibility of a feature that the spec requests or does not request.
fn visibility(is_requested: bool) -> Visibility {
    if is_requested {
        Visibility::Visible
    } else {
        Visibility::Hidden
    }
}

/// Checks that this host can continue saved vCPUs, and removes the values that are specific to the
/// previous host.
///
/// # Errors
///
/// Fails if the processor of the host lacks a feature that the guest knows.
pub(in crate::machine) fn check_saved(
    vcpus: &mut [SavedVcpu],
    host: &HostProcessor,
) -> Result<(), MachineError> {
    for vcpu in vcpus {
        let processor = vcpu.processor();
        kiln_cpu::check(&processor, host)?;
        kiln_cpu::adapt_saved_state(&mut vcpu.state, &processor);
    }
    Ok(())
}

/// Checks that this host can continue a guest with this processor, before its state is available.
///
/// # Errors
///
/// Fails if the processor of the host lacks a feature that the guest knows.
pub(in crate::machine) fn check_described(
    guest: &ProcessorDescription,
    host: &HostProcessor,
    _hypervisor: &dyn Hypervisor,
) -> Result<(), MachineError> {
    Ok(kiln_cpu::check(guest, host)?)
}

/// Checks that this vCPU, which is new, can have a time stamp counter with this frequency.
///
/// # Errors
///
/// Fails if the frequency differs from that of the host, and the processor cannot scale the
/// counter.
pub(in crate::machine) fn check_counter(vcpu: &dyn Vcpu, hz: u64) -> Result<(), MachineError> {
    let khz = u32::try_from(hz / 1000).unwrap_or(u32::MAX);
    Ok(vcpu.check_tsc_khz(khz)?)
}

/// Checks that the processor of this host can continue a saved guest, without a restore.
///
/// # Errors
///
/// Fails if the processor of the host lacks a feature that the guest knows, or cannot provide the
/// frequency of the guest's time stamp counter.
pub(in crate::machine) fn check_host(
    saved: &[SavedVcpu],
    clocks: &SavedClocks,
    hypervisor: &dyn Hypervisor,
) -> Result<(), MachineError> {
    let host = HostProcessor::read(hypervisor)?;
    for vcpu in saved {
        kiln_cpu::check(&vcpu.processor(), &host)?;
    }
    clocks.check(u32::try_from(saved.len()).unwrap_or(u32::MAX))?;
    Ok(hypervisor.check_tsc_khz(clocks.tsc_khz)?)
}

/// Returns the size of the physical addresses of a guest in bits.
///
/// # Errors
///
/// Fails if the host refuses to describe the CPU.
pub(in crate::machine) fn guest_address_bits(
    spec: &CpuSpec,
    groundwork: &mut Groundwork,
) -> Result<u32, MachineError> {
    let host = groundwork.host_processor()?.address_bits();
    let profile = spec.profile.as_ref();
    let limit = profile.and_then(|profile| profile.address_bits);
    Ok(limit.map_or(host, |limit| limit.min(host)))
}
