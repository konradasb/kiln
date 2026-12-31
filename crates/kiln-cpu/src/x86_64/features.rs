//! CPU features that are visible to the guest.
//!
//! KVM returns only features that work in a guest, so most leaves stay unchanged.

use kiln_cpu_profile::CpuVendor;
use kiln_hypervisor::CpuidLeaf;

use crate::x86_64::cpuid_table::{CpuidTable, clear_bits, set_bits};
use crate::x86_64::{OptionalFeatures, Visibility, hyper_v};

/// The leaf with the basic features.
pub(super) const FEATURES: u32 = 0x1;

/// The leaf with the extended features.
pub(super) const MORE_FEATURES: u32 = 0x7;

/// The leaf with Intel's performance counters.
pub(super) const INTEL_COUNTERS: u32 = 0xa;

/// The leaf with the layout of the extended processor state (XSAVE).
pub(super) const EXTENDED_STATE: u32 = 0xd;

/// The state components of the AMX tile registers: configuration and data.
const TILE_STATES: u32 = 1 << 17 | 1 << 18;

/// The leaves with the AMX tile registers and the matrix multiplication unit.
const TILE_LEAVES: [u32; 2] = [0x1d, 0x1e];

/// The state components of shadow stacks, in user mode and in supervisor mode.
const SHADOW_STACK_STATES: [u32; 2] = [11, 12];

/// The leaf with Intel's last branch records.
const INTEL_BRANCH_RECORDS: u32 = 0x1c;

/// The leaf with the hypervisor vendor and the highest hypervisor leaf.
const HYPERVISOR: u32 = 0x4000_0000;

/// The leaf with the frequencies of the time stamp counter and the local APIC timer, a convention
/// that several hypervisors share.
const HYPERVISOR_FREQUENCIES: u32 = 0x4000_0010;

/// The leaf with AMD's features.
pub(super) const AMD_FEATURES: u32 = 0x8000_0001;

/// The leaf with the power management features, including the invariant time stamp counter.
const POWER: u32 = 0x8000_0007;

/// The leaf with the address sizes.
pub(super) const ADDRESS_SIZES: u32 = 0x8000_0008;

/// The leaf with the details of AMD's virtualization instructions (SVM).
pub(super) const AMD_VIRTUALIZATION: u32 = 0x8000_000a;

/// The bit for Intel's virtualization instructions (VMX) in the register ECX of [`FEATURES`].
const VMX: u32 = 1 << 5;

/// The bit for AMD's virtualization instructions (SVM) in the register ECX of [`AMD_FEATURES`].
const SVM: u32 = 1 << 2;

/// The leaf with AMD's performance counters.
pub(super) const AMD_COUNTERS: u32 = 0x8000_0022;

/// The frequency of the local APIC timer, a constant of KVM.
const APIC_TIMER_KHZ: u32 = 1_000_000;

/// Returns whether the time stamp counter is invariant, that is, has a constant frequency.
pub(super) fn has_steady_tsc(supported: &[CpuidLeaf]) -> bool {
    supported
        .iter()
        .any(|leaf| leaf.function == POWER && leaf.edx & 1 << 8 != 0)
}

/// Adds the information that a hypervisor must provide, and removes features that the guest must
/// not use.
pub(super) fn describe(
    table: &mut CpuidTable,
    optional_features: OptionalFeatures,
    tsc_khz: Option<u32>,
) {
    let vendor = table.vendor();
    table.change(FEATURES, |leaf| {
        // The bits for the presence of a hypervisor and for the TSC deadline timer. KVM leaves both
        // to the VMM.
        set_bits(&mut leaf.ecx, 1 << 31 | 1 << 24);
    });
    if vendor == CpuVendor::Amd {
        // KVM emulates `IA32_ARCH_CAPABILITIES` on AMD too. No AMD processor has this register, and
        // some guests fail if it exists.
        table.change(MORE_FEATURES, |leaf| {
            if leaf.index == Some(0) {
                clear_bits(&mut leaf.edx, 1 << 29);
            }
        });
    }
    hide_shadow_stacks(table);
    hide_unusable_tiles(table);
    if optional_features.performance_counters == Visibility::Hidden {
        hide_performance_counters(table);
    }
    if optional_features.nested_virtualization == Visibility::Hidden {
        hide_virtualization(table);
    }
    if let Some(tsc_khz) = tsc_khz {
        tell_frequencies(table, tsc_khz);
    }
    if optional_features.hyper_v == Visibility::Visible {
        hyper_v::add(table);
    }
}

/// Removes shadow stacks, and indirect branch tracking, which uses the same registers.
///
/// A snapshot does not contain the supervisor shadow stack pointer, so a restored guest would
/// continue with a wrong value.
fn hide_shadow_stacks(table: &mut CpuidTable) {
    table.change(MORE_FEATURES, |leaf| {
        if leaf.index == Some(0) {
            clear_bits(&mut leaf.ecx, 1 << 7);
            clear_bits(&mut leaf.edx, 1 << 20);
        }
    });
    table.change(EXTENDED_STATE, |leaf| match leaf.index {
        Some(1) => clear_bits(&mut leaf.ecx, 1 << 11 | 1 << 12),
        Some(index) if SHADOW_STACK_STATES.contains(&index) => {
            // Zero in all registers means that the component does not exist.
            (leaf.eax, leaf.ebx, leaf.ecx, leaf.edx) = (0, 0, 0, 0);
        }
        _ => {}
    });
}

/// Removes AMX if the guest cannot enable the state components of the tile registers.
///
/// KVM supports these components only in a process that has requested them
/// (`ARCH_REQ_XCOMP_GUEST_PERM`), which Kiln does not do. KVM reports the instructions in any case.
fn hide_unusable_tiles(table: &mut CpuidTable) {
    let state = table.answer(EXTENDED_STATE, Some(0));
    if state.is_some_and(|leaf| leaf.eax & TILE_STATES == TILE_STATES) {
        return;
    }
    table.change(MORE_FEATURES, |leaf| match leaf.index {
        // AMX-BF16, AMX-TILE and AMX-INT8.
        Some(0) => clear_bits(&mut leaf.edx, 1 << 22 | 1 << 24 | 1 << 25),
        Some(1) => {
            // AMX-FP16 and AMX-COMPLEX.
            clear_bits(&mut leaf.eax, 1 << 21);
            clear_bits(&mut leaf.edx, 1 << 8);
        }
        _ => {}
    });
    for function in TILE_LEAVES {
        table.remove(function);
    }
}

/// Returns whether the processor has virtualization instructions.
pub(super) fn has_virtualization(table: &CpuidTable) -> bool {
    let has = |function, bit| {
        let leaf = table.answer(function, None);
        leaf.is_some_and(|leaf| leaf.ecx & bit != 0)
    };
    has(FEATURES, VMX) || has(AMD_FEATURES, SVM)
}

/// Removes the virtualization instructions. KVM then also rejects them if a guest tries them.
fn hide_virtualization(table: &mut CpuidTable) {
    table.change(FEATURES, |leaf| clear_bits(&mut leaf.ecx, VMX));
    table.change(AMD_FEATURES, |leaf| clear_bits(&mut leaf.ecx, SVM));
    table.remove(AMD_VIRTUALIZATION);
}

/// Removes all features related to performance counters.
fn hide_performance_counters(table: &mut CpuidTable) {
    for function in [INTEL_COUNTERS, INTEL_BRANCH_RECORDS, AMD_COUNTERS] {
        table.remove(function);
    }
    // The register `IA32_PERF_CAPABILITIES`.
    table.change(FEATURES, |leaf| clear_bits(&mut leaf.ecx, 1 << 15));
    // Architectural last branch records.
    table.change(MORE_FEATURES, |leaf| {
        if leaf.index == Some(0) {
            clear_bits(&mut leaf.edx, 1 << 19);
        }
    });
    // Counters of the cores, the memory controller and the last-level cache.
    table.change(AMD_FEATURES, |leaf| {
        clear_bits(&mut leaf.ecx, 1 << 23 | 1 << 24 | 1 << 28);
    });
}

/// Adds the leaf with the frequencies of the time stamp counter and the local APIC timer.
fn tell_frequencies(table: &mut CpuidTable, tsc_khz: u32) {
    table.change(HYPERVISOR, |leaf| {
        leaf.eax = leaf.eax.max(HYPERVISOR_FREQUENCIES);
    });
    let frequencies = CpuidLeaf {
        function: HYPERVISOR_FREQUENCIES,
        index: None,
        eax: tsc_khz,
        ebx: APIC_TIMER_KHZ,
        ecx: 0,
        edx: 0,
    };
    table.replace(HYPERVISOR_FREQUENCIES, [frequencies]);
}
