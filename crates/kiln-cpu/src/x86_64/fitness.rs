//! Compatibility check between the processor of a saved guest and that of a host.
//!
//! A guest reads the features of its processor once at boot. KVM accepts a description with
//! features that the host lacks. A restored guest would then continue, and fail later with an
//! invalid opcode or a missing register. The check detects this before the restore.

use kiln_cpu_profile::FeatureSet;
use thiserror::Error;

use crate::x86_64::cpuid_table::CpuidTable;
use crate::x86_64::host_processor::address_bits;
use crate::x86_64::{HostProcessor, ProcessorDescription, feature_words, hyper_v};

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
}

/// Checks that a guest with the processor `guest` can continue on the processor `host`.
///
/// # Errors
///
/// Fails if the host is not compatible.
pub fn check(guest: &ProcessorDescription, host: &HostProcessor) -> Result<(), UnfitProcessor> {
    let mut guest_table = CpuidTable::new(&guest.cpuid);
    hyper_v::remove(&mut guest_table);
    let host_table = CpuidTable::new(&host.cpuid);
    if guest_table.vendor() != host_table.vendor() {
        return Err(UnfitProcessor::OtherVendor);
    }
    let known = feature_words::read(&guest_table, guest.arch_capabilities.unwrap_or(0));
    let offered = feature_words::read(&host_table, host.arch_capabilities);
    let vulnerabilities = FeatureSet::vulnerabilities();
    let missing = known.without(&offered).without(&vulnerabilities);
    if !missing.is_empty() {
        return Err(UnfitProcessor::Lacks(missing));
    }
    let unknown = (offered & vulnerabilities).without(&known);
    // Without the register, the guest derives the vulnerabilities from the processor model.
    if guest.arch_capabilities.is_some() && !unknown.is_empty() {
        return Err(UnfitProcessor::Vulnerable(unknown));
    }
    let [guest, host] = [guest_table, host_table].map(|table| address_bits(&table));
    if guest > host {
        return Err(UnfitProcessor::ShorterAddresses { guest, host });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_hypervisor::CpuidLeaf;

    use super::*;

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
