//! The x86-64 part of the KVM backend: preparation of a VM, `cpuid` and registers.

mod debugging;
mod hyper_v;
mod refused_entry;
mod registers;
mod vcpu;
mod vcpu_clock;
mod vcpu_state;
mod vm_clock;

use std::ops::RangeInclusive;
use std::time::Duration;

use kiln_hypervisor::{
    ARCH_CAPABILITIES, ClockReading, CpuidLeaf, HostFeatures, Hypervisor, HypervisorError,
    INTERRUPT_PINS, MICROCODE_REVISION, ModelRegister, VmArchitecture,
};
use kvm_bindings::{
    CpuId, KVM_CAP_SPLIT_IRQCHIP, KVM_CPUID_FLAG_SIGNIFCANT_INDEX, KVM_MAX_CPUID_ENTRIES, Msrs,
    kvm_cpuid_entry2, kvm_enable_cap, kvm_msr_entry,
};
use kvm_ioctls::{Cap, VcpuFd, VmFd};

use super::vm::KvmVm;
use super::{Kvm, refused};
pub(super) use debugging::{set_debugging, trap};
pub(super) use refused_entry::describe as describe_refused_entry;
pub(super) use vcpu::{VcpuDetails, report_pause};

/// The KVM capabilities that only x86-64 requires, with their names for error messages.
pub(super) const REQUIRED_CAPABILITIES: &[(Cap, &str)] = &[
    (Cap::IoeventfdNoLength, "KVM_CAP_IOEVENTFD_NO_LENGTH"),
    (Cap::SplitIrqchip, "KVM_CAP_SPLIT_IRQCHIP"),
    (Cap::SetIdentityMapAddr, "KVM_CAP_SET_IDENTITY_MAP_ADDR"),
    (Cap::SetTssAddr, "KVM_CAP_SET_TSS_ADDR"),
];

/// The number of interrupt lines, from line 0, that KVM routes to a pin of its interrupt
/// controller. KVM has no controller with pins, because Kiln emulates the I/O APIC.
pub(super) const PIN_ROUTES: u32 = 0;

/// The flags of a route for a message-signalled interrupt.
pub(super) const MESSAGE_ROUTE_FLAGS: u32 = 0;

/// Raises no interrupt, because KVM has no controller with pins.
pub(super) fn raise_pin(_vm: &VmFd, _pin: u32) {}

/// The guest address of the identity map, a page that KVM uses. Some Intel processors require it to
/// run a guest without paging. The address is in the device region, directly below the last 256 KiB
/// before 4 GiB, which firmware uses.
const IDENTITY_MAP_ADDRESS: u64 = 0xfffb_c000;

/// The guest address of the task state segment, three pages that KVM uses on the same processors.
const TASK_STATE_ADDRESS: usize = 0xfffb_d000;

/// The maximum number of model-specific registers per request.
const KVM_MAX_MSR_ENTRIES: usize = 256;

/// The model-specific register `IA32_TSC_DEADLINE`, which contains the deadline of the local APIC
/// timer.
const TIMER_DEADLINE: u32 = 0x6e0;

/// The memory type range registers (MTRRs): the 8 variable ranges that KVM provides, the fixed
/// ranges of 64 KiB, 16 KiB and 4 KiB, and `IA32_MTRR_DEF_TYPE`. `IA32_MTRRCAP` is constant.
const MEMORY_TYPES: [RangeInclusive<u32>; 5] = [
    0x200..=0x20f,
    0x250..=0x250,
    0x258..=0x259,
    0x268..=0x26f,
    0x2ff..=0x2ff,
];

/// The part of a KVM VM that depends on the architecture.
#[derive(Debug)]
pub(super) struct VmDetails {
    /// The indices of all model-specific registers that the vCPUs can have.
    model_register_indexes: Vec<u32>,
}

impl VmDetails {
    /// Prepares a new VM for its vCPUs.
    pub(super) fn prepare(kvm: &kvm_ioctls::Kvm, vm: &VmFd) -> Result<Self, HypervisorError> {
        prepare(vm)?;
        Ok(Self {
            model_register_indexes: model_register_indexes(kvm)?,
        })
    }
}

/// Creates a VM.
pub(super) fn create_vm(kvm: &kvm_ioctls::Kvm) -> Result<VmFd, kvm_ioctls::Error> {
    kvm.create_vm()
}

impl HostFeatures for Kvm {
    fn supported_cpuid(&self) -> Result<Vec<CpuidLeaf>, HypervisorError> {
        supported_cpuid(&self.device)
    }

    /// KVM scales the counter per vCPU, so this requires a temporary VM.
    fn check_tsc_khz(&self, khz: u32) -> Result<(), HypervisorError> {
        let vm = self.create_vm()?;
        vm.create_vcpu(0)?.set_tsc_khz(khz)
    }

    fn offers_hyper_v(&self) -> bool {
        hyper_v::is_offered(&self.device)
    }

    fn arch_capabilities(&self) -> Result<u64, HypervisorError> {
        Ok(host_register(&self.device, ARCH_CAPABILITIES)?.unwrap_or(0))
    }

    fn microcode_revision(&self) -> Result<Option<u64>, HypervisorError> {
        host_register(&self.device, MICROCODE_REVISION)
    }
}

impl VmArchitecture for KvmVm {
    fn clock(&self) -> Result<ClockReading, HypervisorError> {
        let clock = self.machine.file.get_clock();
        let clock = clock.map_err(refused("read the clock of a VM"))?;
        Ok(vm_clock::reading(&clock))
    }

    fn set_clock(&self, guest: Duration, since: Option<Duration>) -> Result<(), HypervisorError> {
        let clock = vm_clock::to_set(guest, since);
        self.machine
            .file
            .set_clock(&clock)
            .map_err(refused("set the clock of a VM"))
    }
}

/// Prepares a new VM for its vCPUs. KVM emulates only the local APICs, which are critical for
/// performance. Kiln emulates the I/O APIC. See decision 0012.
fn prepare(vm: &VmFd) -> Result<(), HypervisorError> {
    vm.set_identity_map_address(IDENTITY_MAP_ADDRESS)
        .map_err(refused("place the identity map"))?;
    vm.set_tss_address(TASK_STATE_ADDRESS)
        .map_err(refused("place the task state segment"))?;
    let mut split_irqchip = kvm_enable_cap {
        cap: KVM_CAP_SPLIT_IRQCHIP,
        ..Default::default()
    };
    // For these lines, KVM reports the end of a level-triggered interrupt.
    split_irqchip.args[0] = INTERRUPT_PINS.into();
    vm.enable_cap(&split_irqchip)
        .map_err(refused("create the local APICs"))
}

/// Returns the `cpuid` leaves with all supported features.
fn supported_cpuid(kvm: &kvm_ioctls::Kvm) -> Result<Vec<CpuidLeaf>, HypervisorError> {
    let cpuid = kvm
        .get_supported_cpuid(KVM_MAX_CPUID_ENTRIES)
        .map_err(refused("list the supported CPUID"))?;
    let leaf = |entry: &kvm_cpuid_entry2| CpuidLeaf {
        function: entry.function,
        index: (entry.flags & KVM_CPUID_FLAG_SIGNIFCANT_INDEX != 0).then_some(entry.index),
        eax: entry.eax,
        ebx: entry.ebx,
        ecx: entry.ecx,
        edx: entry.edx,
    };
    Ok(cpuid.as_slice().iter().map(leaf).collect())
}

/// Returns the value that KVM reports for a model-specific register of the host, or `None` if KVM
/// does not report this register.
fn host_register(kvm: &kvm_ioctls::Kvm, index: u32) -> Result<Option<u64>, HypervisorError> {
    let mut register = msrs(&[ModelRegister { index, value: 0 }])?;
    let count = kvm
        .get_msrs(&mut register)
        .map_err(refused("read a model-specific register of the host"))?;
    let read = register.as_slice().iter().take(count);
    Ok(read.map(|entry| entry.data).next())
}

/// Sets the `cpuid` leaves of a vCPU.
fn set_cpuid(vcpu: &VcpuFd, leaves: &[CpuidLeaf]) -> Result<(), HypervisorError> {
    let entry = |leaf: &CpuidLeaf| kvm_cpuid_entry2 {
        function: leaf.function,
        index: leaf.index.unwrap_or(0),
        flags: leaf.index.map_or(0, |_| KVM_CPUID_FLAG_SIGNIFCANT_INDEX),
        eax: leaf.eax,
        ebx: leaf.ebx,
        ecx: leaf.ecx,
        edx: leaf.edx,
        ..Default::default()
    };
    let entries: Vec<_> = leaves.iter().map(entry).collect();
    let cpuid = CpuId::from_entries(&entries).map_err(|_| HypervisorError::TooManyCpuidLeaves {
        count: leaves.len(),
    })?;
    vcpu.set_cpuid2(&cpuid).map_err(refused("set the CPUID"))
}

/// Returns the indices of all model-specific registers that are part of the state of a vCPU.
fn model_register_indexes(kvm: &kvm_ioctls::Kvm) -> Result<Vec<u32>, HypervisorError> {
    let list = kvm
        .get_msr_index_list()
        .map_err(refused("list the model-specific registers"))?;
    // KVM does not list the memory type registers, but guests and firmware change them.
    let mut indexes = list.as_slice().to_vec();
    let unlisted = MEMORY_TYPES.into_iter().flatten();
    let unlisted: Vec<_> = unlisted.filter(|index| !indexes.contains(index)).collect();
    indexes.extend(unlisted);
    Ok(indexes)
}

/// Reads model-specific registers of a vCPU.
fn model_registers(vcpu: &VcpuFd, indexes: &[u32]) -> Result<Vec<ModelRegister>, HypervisorError> {
    let registers = indexes.iter().map(|index| ModelRegister {
        index: *index,
        value: 0,
    });
    // KVM limits the number of registers per request.
    let mut found = Vec::with_capacity(indexes.len());
    for batch in registers.collect::<Vec<_>>().chunks(KVM_MAX_MSR_ENTRIES) {
        let mut msrs = msrs(batch)?;
        let count = vcpu
            .get_msrs(&mut msrs)
            .map_err(refused("read model-specific registers"))?;
        check_all_done("read", batch, count)?;
        found.extend(msrs.as_slice().iter().map(|entry| ModelRegister {
            index: entry.index,
            value: entry.data,
        }));
    }
    Ok(found)
}

/// Writes model-specific registers of a vCPU.
fn set_model_registers(vcpu: &VcpuFd, registers: &[ModelRegister]) -> Result<(), HypervisorError> {
    for batch in registers.chunks(KVM_MAX_MSR_ENTRIES) {
        let count = vcpu
            .set_msrs(&msrs(batch)?)
            .map_err(refused("write model-specific registers"))?;
        check_all_done("write", batch, count)?;
    }
    Ok(())
}

/// Converts registers to the structure of KVM.
fn msrs(registers: &[ModelRegister]) -> Result<Msrs, HypervisorError> {
    let entry = |register: &ModelRegister| kvm_msr_entry {
        index: register.index,
        data: register.value,
        ..Default::default()
    };
    let entries: Vec<_> = registers.iter().map(entry).collect();
    Msrs::from_entries(&entries).map_err(|_| HypervisorError::Refused {
        action: "access this number of model-specific registers",
        source: std::io::ErrorKind::InvalidInput.into(),
    })
}

/// Checks that KVM has processed all registers. KVM stops at the first register that it cannot
/// access, and returns the number of registers before it. The error contains this register.
fn check_all_done(
    action: &'static str,
    registers: &[ModelRegister],
    count: usize,
) -> Result<(), HypervisorError> {
    registers.get(count).map_or(Ok(()), |register| {
        Err(HypervisorError::ModelRegister {
            action,
            index: register.index,
        })
    })
}
