//! Compatibility check between the processor of a saved guest and that of a host.
//!
//! A guest reads the features of its processor once at boot. KVM accepts a description with
//! features that the host lacks. A restored guest would then continue, and fail later with an
//! invalid opcode or a missing register. The check detects this before the restore.

use kiln_cpu_profile::FeatureSet;
use thiserror::Error;

use crate::x86_64::cpuid_table::CpuidTable;
use crate::x86_64::feature_words::detect;
use crate::x86_64::features::{AMD_COUNTERS, INTEL_COUNTERS};
use crate::x86_64::{HostProcessor, ProcessorDescription};

/// Error of a guest that cannot continue on a host.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[non_exhaustive]
pub enum UnfitProcessor {
    /// The vendors differ. Intel and AMD processors behave differently beyond their CPUID features.
    #[error("the guest has run on a processor of another vendor")]
    OtherVendor,
    /// The host lacks features that the guest may use.
    #[error("the host's processor or KVM lacks CPU features that the guest knows of: {0}")]
    Lacks(FeatureSet),
    /// The host has vulnerabilities for which the guest has not enabled mitigations.
    #[error("the host's processor has vulnerabilities that the guest does not know of: {0}")]
    Vulnerable(FeatureSet),
    /// The physical addresses of the host are shorter, and the guest may use addresses beyond them.
    #[error("the guest has physical addresses of {guest} bits, and the host's processor of {host}")]
    ShorterAddresses {
        /// The address size of the guest in bits.
        guest: u32,
        /// The address size of the host in bits.
        host: u32,
    },
    /// The host lacks performance counters that the guest may use.
    #[error(
        "the guest has more or wider performance counters than the host's processor and KVM support"
    )]
    FewerCounters,
}

/// Checks that a guest with the processor `guest` can continue on the processor `host`.
///
/// # Errors
///
/// Fails if the host is not compatible.
pub fn check(guest: &ProcessorDescription, host: &HostProcessor) -> Result<(), UnfitProcessor> {
    let (guest_table, host_table) = (CpuidTable::new(&guest.cpuid), CpuidTable::new(&host.cpuid));
    let guest = detect(&guest_table, guest.arch_capabilities);
    let host = detect(&host_table, Some(host.arch_capabilities));
    if guest.vendor != host.vendor {
        return Err(UnfitProcessor::OtherVendor);
    }
    let missing = guest.required_features().without(&host.features);
    if !missing.is_empty() {
        return Err(UnfitProcessor::Lacks(missing));
    }
    let unknown = host.features & guest.excluded_vulnerabilities();
    if !unknown.is_empty() {
        return Err(UnfitProcessor::Vulnerable(unknown));
    }
    let (guest, host) = (guest.address_bits, host.address_bits);
    if guest > host {
        return Err(UnfitProcessor::ShorterAddresses { guest, host });
    }
    let mut counters = counters(&guest_table)
        .into_iter()
        .zip(counters(&host_table));
    if counters.any(|(guest, host)| guest > host) {
        return Err(UnfitProcessor::FewerCounters);
    }
    Ok(())
}

/// Returns the versions, numbers and widths of the performance counters. All are 0 if the counters
/// are hidden.
fn counters(table: &CpuidTable) -> [u32; 7] {
    let bits = |register: u32, first: u32, mask: u32| (register >> first) & mask;
    let registers = |function| {
        let leaf = table.answer(function, None);
        leaf.map_or([0; 3], |leaf| [leaf.eax, leaf.ebx, leaf.edx])
    };
    let [general, _, fixed] = registers(INTEL_COUNTERS);
    let [amd_version, amd_numbers, _] = registers(AMD_COUNTERS);
    [
        bits(general, 0, 0xff),
        bits(general, 8, 0xff),
        bits(general, 16, 0xff),
        bits(fixed, 0, 0x1f),
        bits(fixed, 5, 0xff),
        bits(amd_version, 0, 1),
        bits(amd_numbers, 0, 0xf),
    ]
}

#[cfg(test)]
mod tests {
    use kiln_hypervisor::CpuidLeaf;

    use super::*;
    use crate::x86_64::hyper_v;

    /// Returns a processor of a vendor with these features.
    fn processor(vendor: [u8; 4], more_features: u32, address_bits: u32) -> ProcessorDescription {
        let leaf = |function, index, [eax, ebx, ecx, edx]: [u32; 4]| CpuidLeaf {
            function,
            index,
            eax,
            ebx,
            ecx,
            edx,
        };
        let cpuid = vec![
            leaf(0, None, [0x20, u32::from_le_bytes(vendor), 0, 0]),
            leaf(1, None, [0, 0x0780_0800, 1 << 21, 1]),
            leaf(7, Some(0), [0, more_features, 0, 1 << 29]),
            leaf(0x8000_0008, None, [0x3000 | address_bits, 0, 0, 0]),
        ];
        ProcessorDescription {
            cpuid,
            arch_capabilities: Some(0),
            microcode_revision: None,
        }
    }

    /// Returns a host with this processor.
    fn host(processor: &ProcessorDescription) -> HostProcessor {
        HostProcessor {
            cpuid: processor.cpuid.clone(),
            arch_capabilities: processor.arch_capabilities.unwrap(),
            microcode_revision: None,
        }
    }

    #[test]
    fn a_processor_that_has_more_fits() {
        let guest = processor(*b"Genu", 1 << 5, 39);
        assert_eq!(check(&guest, &host(&guest)), Ok(()));
        let newer = processor(*b"Genu", 1 << 5 | 1 << 16, 46);
        assert_eq!(check(&guest, &host(&newer)), Ok(()));
    }

    #[test]
    fn what_kiln_adds_is_not_missed() {
        let mut guest = processor(*b"Genu", 0, 39);
        let host = host(&guest);
        guest.cpuid[1].ecx |= 1 << 31 | 1 << 24;
        guest.cpuid[1].edx |= 1 << 28;
        assert_eq!(check(&guest, &host), Ok(()));
    }

    #[test]
    fn the_hyper_v_interface_is_not_missed() {
        let mut guest = processor(*b"Genu", 0, 39);
        let kvm = |function, eax| CpuidLeaf {
            function,
            eax,
            ..guest.cpuid[0]
        };
        let kvm = [kvm(0x4000_0000, 0x4000_0001), kvm(0x4000_0001, 0xfb)];
        guest.cpuid.extend(kvm);
        let host = host(&guest);
        let mut table = CpuidTable::new(&guest.cpuid);
        hyper_v::add(&mut table);
        guest.cpuid = table.into_leaves();
        assert_eq!(check(&guest, &host), Ok(()));
        // The guest still knows the features of KVM.
        let clock = |leaf: &&mut CpuidLeaf| leaf.function == 0x4000_0101;
        guest.cpuid.iter_mut().find(clock).unwrap().eax |= 1 << 14;
        let error = check(&guest, &host).unwrap_err().to_string();
        assert!(
            error.contains("0x40000001") || error.contains("kvm"),
            "{error}"
        );
    }

    #[test]
    fn all_that_is_missing_is_named() {
        let mut guest = processor(*b"Genu", 1 << 5 | 1 << 16 | 1 << 13, 39);
        guest.cpuid[1].edx |= 1 << 8;
        guest.cpuid[2].ecx |= 1 << 31;
        let mut host = host(&processor(*b"Genu", 1 << 5, 39));
        let error = check(&guest, &host).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the host's processor or KVM lacks CPU features that the guest knows of: cx8, avx512f, \
             bit 31 of ECX in CPUID 0x7.0"
        );
        // A whole function can be missing.
        host.cpuid.truncate(2);
        let error = check(&guest, &host).unwrap_err().to_string();
        assert!(error.contains("cx8, avx2, avx512f"), "{error}");
    }

    #[test]
    fn a_guest_knows_the_vulnerabilities_of_its_processor() {
        let with = |arch_capabilities| ProcessorDescription {
            arch_capabilities: Some(arch_capabilities),
            ..processor(*b"Genu", 0, 39)
        };
        let (rdcl_no, rsba) = (1 << 0, 1 << 2);
        let error = check(&with(rdcl_no), &host(&with(0))).unwrap_err();
        assert!(error.to_string().ends_with("knows of: rdcl_no"), "{error}");
        let error = check(&with(0), &host(&with(rsba))).unwrap_err();
        assert!(error.to_string().ends_with("not know of: rsba"), "{error}");
        // Unnecessary mitigations in the guest are harmless.
        assert_eq!(check(&with(rsba), &host(&with(rdcl_no))), Ok(()));
    }

    #[test]
    fn a_host_with_fewer_performance_counters_does_not_fit() {
        for (vendor, function, [eax, ebx, edx], smaller) in [
            // Version 2, with 8 general and 4 fixed counters of 48 bits.
            (
                *b"Genu",
                INTEL_COUNTERS,
                [0x0730_0802, 0, 0x604],
                [0x0730_0402, 0, 0x604],
            ),
            (
                *b"Genu",
                INTEL_COUNTERS,
                [0x0730_0802, 0, 0x604],
                [0x0730_0802, 0, 0x603],
            ),
            (*b"Auth", AMD_COUNTERS, [1, 6, 0], [1, 4, 0]),
        ] {
            let with = |[eax, ebx, edx]: [u32; 3]| {
                let mut processor = processor(vendor, 0, 39);
                processor.cpuid.push(CpuidLeaf {
                    function,
                    index: None,
                    eax,
                    ebx,
                    ecx: 0,
                    edx,
                });
                processor
            };
            let (more, fewer) = (with([eax, ebx, edx]), with(smaller));
            let none = processor(vendor, 0, 39);
            for (guest, host_processor) in [(&more, &fewer), (&more, &none), (&fewer, &none)] {
                let error = check(guest, &host(host_processor)).unwrap_err();
                assert_eq!(error, UnfitProcessor::FewerCounters);
            }
            for (guest, host_processor) in [(&more, &more), (&fewer, &more), (&none, &fewer)] {
                assert_eq!(check(guest, &host(host_processor)), Ok(()));
            }
        }
    }

    #[test]
    fn another_vendor_or_shorter_addresses_do_not_fit() {
        let guest = processor(*b"Genu", 0, 46);
        let other = host(&processor(*b"Auth", 0, 48));
        let error = check(&guest, &other).unwrap_err();
        assert_eq!(error, UnfitProcessor::OtherVendor);
        let error = check(&guest, &host(&processor(*b"Genu", 0, 39))).unwrap_err();
        let expected = UnfitProcessor::ShorterAddresses {
            guest: 46,
            host: 39,
        };
        assert_eq!(error, expected);
    }
}
