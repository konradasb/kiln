//! Model-specific registers that firmware normally initialises, and whose values a kernel relies
//! on.

use kiln_cpu_profile::CpuVendor;
use kiln_hypervisor::{
    ARCH_CAPABILITIES, HypervisorError, MICROCODE_REVISION, ModelRegister, Vcpu, VcpuState,
};

use crate::x86_64::ProcessorDescription;
use crate::x86_64::cpuid_table::CpuidTable;
use crate::x86_64::features::FEATURES;

/// `IA32_MISC_ENABLE`: switches for processor features.
const MISC_ENABLE: u32 = 0x1a0;

/// The bit that enables fast string instructions. KVM clears it initially, and Linux then uses a
/// slower method to copy memory.
const FAST_STRINGS: u64 = 1 << 0;

/// `IA32_MTRR_DEF_TYPE`: the default memory type.
const DEFAULT_MEMORY_TYPE: u32 = 0x2ff;

/// The bit that enables the memory type range registers.
const MEMORY_TYPES_ENABLED: u64 = 1 << 11;

/// The memory type write-back. Kernels select a different type for mappings of devices.
const WRITE_BACK: u64 = 6;

/// The default memory type of a new guest.
const INITIAL_MEMORY_TYPE: ModelRegister = ModelRegister {
    index: DEFAULT_MEMORY_TYPE,
    value: MEMORY_TYPES_ENABLED | WRITE_BACK,
};

/// AMD's hardware configuration register (`HWCR`).
const AMD_CONFIGURATION: u32 = 0xc001_0015;

/// The bit that declares that the time stamp counter runs at the P0 frequency. If it is clear,
/// Linux reports a firmware bug.
const COUNTS_AT_NAMED_FREQUENCY: u64 = 1 << 24;

/// `IA32_PERF_CAPABILITIES`: the capabilities of the performance counters.
const COUNTER_CAPABILITIES: u32 = 0x345;

/// The feature bit for `IA32_PERF_CAPABILITIES`.
const HAS_COUNTER_CAPABILITIES: u32 = 1 << 15;

/// Initialises the registers of a new vCPU.
pub(super) fn initialise(
    vcpu: &dyn Vcpu,
    processor: &ProcessorDescription,
) -> Result<(), HypervisorError> {
    let mut registers = vcpu.model_registers(&[MISC_ENABLE])?;
    for register in &mut registers {
        register.value |= FAST_STRINGS;
    }
    registers.push(INITIAL_MEMORY_TYPE);
    if let Some(value) = processor.arch_capabilities {
        registers.push(ModelRegister {
            index: ARCH_CAPABILITIES,
            value,
        });
    }
    vcpu.set_model_registers(&registers)?;
    if CpuidTable::new(&processor.cpuid).vendor() == CpuVendor::Amd {
        let configuration = ModelRegister {
            index: AMD_CONFIGURATION,
            value: COUNTS_AT_NAMED_FREQUENCY,
        };
        // Older versions of KVM reject the write. The only consequence is a warning in the guest.
        let _ = vcpu.set_model_registers(&[configuration]);
    }
    if let Some(value) = processor.microcode_revision {
        let revision = ModelRegister {
            index: MICROCODE_REVISION,
            value,
        };
        // With the default value of KVM, Linux assumes the errata of the first microcode. On Zen 5,
        // for example, it disables RDSEED. The write is optional, because Linux also boots then.
        let _ = vcpu.set_model_registers(&[revision]);
    }
    hide_counter_capabilities(vcpu, processor);
    Ok(())
}

/// Clears `IA32_PERF_CAPABILITIES` if the guest has no such register. KVM initialises it from the
/// host's processor, and a different model would reject this value during a restore.
fn hide_counter_capabilities(vcpu: &dyn Vcpu, processor: &ProcessorDescription) {
    if !knows_counter_capabilities(processor) {
        let none = ModelRegister {
            index: COUNTER_CAPABILITIES,
            value: 0,
        };
        // The write fails on versions of KVM without this register, where nothing has to be
        // cleared.
        let _ = vcpu.set_model_registers(&[none]);
    }
}

/// Clears the same register in a saved state. Snapshots of format 1 can contain the value of the
/// host.
pub(super) fn hide_saved_counter_capabilities(
    state: &mut VcpuState,
    processor: &ProcessorDescription,
) {
    if !knows_counter_capabilities(processor) {
        state.set_model_register(COUNTER_CAPABILITIES, 0);
    }
}

/// Adds the default memory type to the saved registers if it is missing. Kiln 1.0 did not save it,
/// so a restored guest would find its memory types disabled. All guests start with this value.
pub(super) fn complete_memory_types(registers: &mut Vec<ModelRegister>) {
    let mut saved = registers.iter();
    if saved.all(|register| register.index != DEFAULT_MEMORY_TYPE) {
        registers.push(INITIAL_MEMORY_TYPE);
    }
}

/// Returns whether the guest has the register `IA32_PERF_CAPABILITIES`.
fn knows_counter_capabilities(processor: &ProcessorDescription) -> bool {
    let mut leaves = processor.cpuid.iter();
    let features = leaves.find(|leaf| leaf.function == FEATURES);
    features.is_some_and(|leaf| leaf.ecx & HAS_COUNTER_CAPABILITIES != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_memory_type_is_completed() {
        let other = ModelRegister {
            index: MISC_ENABLE,
            value: 1,
        };
        let mut registers = vec![other];
        complete_memory_types(&mut registers);
        assert_eq!(registers, [other, INITIAL_MEMORY_TYPE]);
        // The guest has disabled the memory types itself.
        registers[1].value = 0;
        let saved = registers.clone();
        complete_memory_types(&mut registers);
        assert_eq!(registers, saved);
    }
}
