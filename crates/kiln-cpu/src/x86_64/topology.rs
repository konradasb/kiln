//! The CPU topology of a guest: one package, in which each vCPU is a core with one thread. Each
//! core has private L1 and L2 caches, and all cores share the L3 cache.
//!
//! The APIC ID of a vCPU is its index, so the IDs are contiguous.

use kiln_cpu_profile::CpuVendor;
use kiln_hypervisor::CpuidLeaf;

use crate::x86_64::HostCpuid;
use crate::x86_64::cpuid_table::{CpuidTable, put, set_bits};

/// The leaf with the basic features and the APIC ID.
const FEATURES: u32 = 0x1;

/// The leaf with Intel's caches, one per index.
const INTEL_CACHES: u32 = 0x4;

/// The leaf with the topology levels, one per index.
const TOPOLOGY: u32 = 0xb;

/// The second version of this leaf, which supports levels beyond threads and cores.
const TOPOLOGY_WITH_DIES: u32 = 0x1f;

/// The leaf with AMD's features.
const AMD_FEATURES: u32 = 0x8000_0001;

/// The leaf with the number of threads in an AMD package.
const AMD_SIZES: u32 = 0x8000_0008;

/// The leaf with AMD's caches, one per index.
const AMD_CACHES: u32 = 0x8000_001d;

/// The leaf with the core ID in an AMD package.
const AMD_CORE: u32 = 0x8000_001e;

/// The type of the thread level.
const LEVEL_THREADS: u32 = 1;

/// The type of the core level.
const LEVEL_CORES: u32 = 2;

/// The type that ends the list of levels.
const LEVEL_END: u32 = 0;

/// An upper limit for the number of caches, higher than that of any processor.
const MAXIMUM_CACHES: u32 = 16;

/// Describes the position of a vCPU in the topology of a guest.
pub(super) fn describe(table: &mut CpuidTable, host: HostCpuid, max_vcpus: u32, vcpu_index: u32) {
    let max_vcpus = max_vcpus.max(1);
    table.change(FEATURES, |leaf| {
        let ids = max_vcpus.checked_next_power_of_two().unwrap_or(u32::MAX);
        put(&mut leaf.ebx, 16..=23, ids);
        put(&mut leaf.ebx, 24..=31, vcpu_index & 0xff);
        put(&mut leaf.edx, 28..=28, u32::from(max_vcpus > 1));
    });
    let levels = levels(max_vcpus, vcpu_index);
    for function in [TOPOLOGY, TOPOLOGY_WITH_DIES] {
        if table.has(function) {
            table.replace(
                function,
                levels.map(|level| CpuidLeaf { function, ..level }),
            );
        }
    }
    match table.vendor() {
        CpuVendor::Intel => describe_intel_caches(table, max_vcpus),
        CpuVendor::Amd => describe_amd_package(table, host, max_vcpus, vcpu_index),
    }
}

/// Returns the topology levels: threads of a core, cores of a package, and the end of the list.
fn levels(max_vcpus: u32, vcpu_index: u32) -> [CpuidLeaf; 3] {
    [
        (0, 0, 1, LEVEL_THREADS),
        (1, id_width(max_vcpus), max_vcpus, LEVEL_CORES),
        (2, 0, 0, LEVEL_END),
    ]
    .map(|(index, id_width, count, kind)| CpuidLeaf {
        function: TOPOLOGY,
        index: Some(index),
        eax: id_width,
        ebx: count,
        ecx: kind << 8 | index,
        edx: vcpu_index,
    })
}

/// Returns the number of bits in an APIC ID.
fn id_width(max_vcpus: u32) -> u32 {
    u32::BITS.saturating_sub(max_vcpus.saturating_sub(1).leading_zeros())
}

/// Sets the sharing of the caches of an Intel processor.
fn describe_intel_caches(table: &mut CpuidTable, max_vcpus: u32) {
    table.change(INTEL_CACHES, |leaf| {
        if cache_kind(leaf) != 0 {
            share_cache(leaf, max_vcpus);
            // The number of cores in the package. The field has only six bits. Larger guests use
            // the topology levels.
            put(&mut leaf.eax, 26..=31, max_vcpus.saturating_sub(1));
        }
    });
}

/// Sets the package size, the sharing of the caches and the core ID of an AMD processor. KVM does
/// not return the caches, so they are read from the host.
fn describe_amd_package(table: &mut CpuidTable, host: HostCpuid, max_vcpus: u32, vcpu_index: u32) {
    // The bit that declares the topology extensions.
    table.change(AMD_FEATURES, |leaf| set_bits(&mut leaf.ecx, 1 << 22));
    table.change(AMD_SIZES, |leaf| {
        put(&mut leaf.ecx, 0..=7, max_vcpus.saturating_sub(1));
        put(&mut leaf.ecx, 12..=15, id_width(max_vcpus));
    });
    let caches = (0..MAXIMUM_CACHES)
        .map(|index| CpuidLeaf {
            function: AMD_CACHES,
            index: Some(index),
            ..host(AMD_CACHES, index)
        })
        .take_while(|leaf| cache_kind(leaf) != 0)
        .map(|mut leaf| {
            share_cache(&mut leaf, max_vcpus);
            leaf
        });
    table.replace(AMD_CACHES, caches);
    let core = CpuidLeaf {
        function: AMD_CORE,
        index: None,
        eax: vcpu_index,
        // One thread for each core, and one node for the package.
        ebx: vcpu_index & 0xff,
        ecx: 0,
        edx: 0,
    };
    table.replace(AMD_CORE, [core]);
}

/// Returns the type of a cache, or zero at the end of the list. Intel and AMD use the same layout.
fn cache_kind(leaf: &CpuidLeaf) -> u32 {
    leaf.eax & 0x1f
}

/// Declares an L3 cache as shared by all vCPUs, and any other cache as private.
fn share_cache(leaf: &mut CpuidLeaf, max_vcpus: u32) {
    let level = leaf.eax >> 5 & 0b111;
    let others = if level >= 3 {
        max_vcpus.saturating_sub(1)
    } else {
        0
    };
    put(&mut leaf.eax, 14..=25, others);
}
