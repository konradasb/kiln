//! CPUID of the host.

use std::arch::x86_64::__cpuid_count;

use kiln_hypervisor::CpuidLeaf;

/// A function that returns a CPUID leaf of the host for a function and an index.
pub type HostCpuid = fn(function: u32, index: u32) -> CpuidLeaf;

/// Executes `cpuid` on the current processor.
pub(super) fn cpuid(function: u32, index: u32) -> CpuidLeaf {
    let answer = __cpuid_count(function, index);
    CpuidLeaf {
        function,
        index: Some(index),
        eax: answer.eax,
        ebx: answer.ebx,
        ecx: answer.ecx,
        edx: answer.edx,
    }
}
