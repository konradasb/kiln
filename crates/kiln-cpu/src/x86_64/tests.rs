//! Tests of complete descriptions, from the leaves of a host to those of a guest.

use kiln_cpu_profile::{CpuLevel, CpuProfile, CpuSignature, CpuVendor, FeatureSet};

use super::*;

/// Returns a CPUID leaf.
fn leaf(function: u32, index: Option<u32>, [eax, ebx, ecx, edx]: [u32; 4]) -> CpuidLeaf {
    CpuidLeaf {
        function,
        index,
        eax,
        ebx,
        ecx,
        edx,
    }
}

/// The name of a vendor in the registers of leaf 0.
fn vendor(name: &[u8; 12]) -> CpuidLeaf {
    let (words, _) = name.as_chunks::<4>();
    let words: Vec<_> = words.iter().map(|word| u32::from_le_bytes(*word)).collect();
    leaf(0, None, [0x20, words[0], words[2], words[1]])
}

/// A host with one L1 cache and one L3 cache.
fn host(function: u32, index: u32) -> CpuidLeaf {
    let eax = match (function, index) {
        (0x8000_001d, 0) => 0x3fc_4021,
        (0x8000_001d, 1) => 0x3fc_4063,
        _ => 0,
    };
    leaf(function, Some(index), [eax, 0, 0, 0])
}

/// Returns a leaf of a guest with this number of vCPUs.
fn answer(leaves: &[CpuidLeaf], function: u32, index: Option<u32>) -> CpuidLeaf {
    let mut found = leaves
        .iter()
        .filter(|leaf| leaf.function == function && leaf.index == index);
    let leaf = found.next().unwrap();
    assert!(found.next().is_none(), "{function:#x} is there twice");
    *leaf
}

/// Returns the settings of a guest with this number of vCPUs.
fn settings(max_vcpus: u32) -> CpuSettings {
    CpuSettings {
        max_vcpus,
        optional_features: OptionalFeatures::default(),
    }
}

#[test]
fn an_intel_guest_sees_its_own_topology() {
    let supported = [
        vendor(b"GenuineIntel"),
        // The host has 128 APIC IDs, and the ID of this processor is 7.
        leaf(1, None, [0, 0x0780_0800, 0, 1 << 28]),
        leaf(4, Some(0), [0xfc00_4121, 0, 0, 0]),
        leaf(4, Some(1), [0xfc00_4163, 0, 0, 0]),
        leaf(4, Some(2), [0; 4]),
        leaf(0xb, Some(0), [1, 2, 0x100, 7]),
        leaf(0x1f, Some(0), [1, 2, 0x100, 7]),
    ];
    let guest = guest_cpuid(&supported, host, &settings(6), 5, None);
    let features = answer(&guest, 1, None);
    assert_eq!(features.ebx, 0x0508_0800);
    assert_eq!(features.edx, 1 << 28);
    assert_eq!(answer(&guest, 4, Some(0)).eax, 5 << 26 | 0x121);
    assert_eq!(answer(&guest, 4, Some(1)).eax, 5 << 26 | 5 << 14 | 0x163);
    assert_eq!(answer(&guest, 4, Some(2)).eax, 0);
    for function in [0xb, 0x1f] {
        let level = |index| answer(&guest, function, Some(index));
        assert_eq!(level(0), leaf(function, Some(0), [0, 1, 0x100, 5]));
        assert_eq!(level(1), leaf(function, Some(1), [3, 6, 0x201, 5]));
        assert_eq!(level(2), leaf(function, Some(2), [0, 0, 2, 5]));
    }
}

#[test]
fn an_amd_guest_sees_its_own_topology() {
    let supported = [
        vendor(b"AuthenticAMD"),
        leaf(1, None, [0; 4]),
        leaf(7, Some(0), [0, 0, 0, u32::MAX]),
        leaf(0x8000_0001, None, [0, 0, 0, 0]),
        leaf(0x8000_0008, None, [0, 0, 0x707f, 0]),
    ];
    let guest = guest_cpuid(&supported, host, &settings(4), 2, None);
    assert_eq!(answer(&guest, 0x8000_0001, None).ecx, 1 << 22);
    assert_eq!(answer(&guest, 0x8000_0008, None).ecx, 0x2003);
    assert_eq!(answer(&guest, 0x8000_001d, Some(0)).eax, 0x21);
    assert_eq!(answer(&guest, 0x8000_001d, Some(1)).eax, 3 << 14 | 0x63);
    let core = answer(&guest, 0x8000_001e, None);
    assert_eq!((core.eax, core.ebx), (2, 2));
    // The guest has neither `IA32_ARCH_CAPABILITIES`, nor branch tracking, nor branch records, nor
    // AMX, whose state components this host does not support.
    assert_eq!(
        answer(&guest, 7, Some(0)).edx,
        !(1 << 29 | 1 << 20 | 1 << 19 | 1 << 22 | 1 << 24 | 1 << 25)
    );
    assert!(guest.iter().all(|leaf| leaf.function != 0xb));
}

#[test]
fn a_single_vcpu_has_no_threads() {
    let supported = [vendor(b"GenuineIntel"), leaf(1, None, [0, 0, 0, u32::MAX])];
    let features = answer(
        &guest_cpuid(&supported, host, &settings(1), 0, None),
        1,
        None,
    );
    assert_eq!(features.ebx, 1 << 16);
    assert_eq!(features.edx, !(1 << 28));
}

#[test]
fn amx_needs_the_state_of_its_registers() {
    let supported = |state| {
        [
            leaf(7, Some(0), [2, 0, 0, 1 << 22 | 1 << 24 | 1 << 25 | 1 << 4]),
            leaf(7, Some(1), [1 << 21 | 1 << 4, 0, 0, 1 << 8 | 1 << 4]),
            leaf(0xd, Some(0), [state, 0, 0, 0]),
            leaf(0x1d, Some(0), [1, 0, 0, 0]),
            leaf(0x1e, Some(0), [0, 0x4010, 0, 0]),
        ]
    };
    let without_state = supported(0x2e7);
    let guest = guest_cpuid(&without_state, host, &settings(1), 0, None);
    assert_eq!(answer(&guest, 7, Some(0)).edx, 1 << 4);
    let more = answer(&guest, 7, Some(1));
    assert_eq!((more.eax, more.edx), (1 << 4, 1 << 4));
    assert!(
        guest
            .iter()
            .all(|leaf| ![0x1d, 0x1e].contains(&leaf.function))
    );

    let with_state = supported(0x6_02e7);
    let guest = guest_cpuid(&with_state, host, &settings(1), 0, None);
    assert!(with_state.iter().all(|leaf| guest.contains(leaf)));
}

#[test]
fn performance_counters_are_seen_only_on_request() {
    let counters = leaf(0xa, None, [0x0830_0805, 0, 0, 0]);
    let supported = [
        vendor(b"GenuineIntel"),
        leaf(1, None, [0, 0, 1 << 15, 0]),
        counters,
    ];
    let hidden = guest_cpuid(&supported, host, &settings(1), 0, None);
    assert!(!hidden.contains(&counters));
    assert_eq!(answer(&hidden, 1, None).ecx & 1 << 15, 0);
    let mut visible = settings(1);
    visible.optional_features.performance_counters = Visibility::Visible;
    let visible = guest_cpuid(&supported, host, &visible, 0, None);
    assert!(visible.contains(&counters));
    assert_ne!(answer(&visible, 1, None).ecx & 1 << 15, 0);
}

#[test]
fn nested_virtualization_is_seen_only_on_request() {
    let intel = [
        vendor(b"GenuineIntel"),
        leaf(1, None, [0, 0, 1 << 5, 0]),
        leaf(0x8000_0001, None, [0; 4]),
    ];
    let amd = [
        vendor(b"AuthenticAMD"),
        leaf(1, None, [0; 4]),
        leaf(0x8000_0001, None, [0, 0, 1 << 2, 0]),
        leaf(0x8000_000a, None, [1, 0x8000, 0, 1]),
    ];
    let has_virtualization = |cpuid: &[CpuidLeaf]| {
        let bits = [(1, 1 << 5), (0x8000_0001, 1 << 2)];
        let has_bit = bits.map(|(function, bit)| answer(cpuid, function, None).ecx & bit != 0);
        let details = cpuid.iter().any(|leaf| leaf.function == 0x8000_000a);
        has_bit.contains(&true) || details
    };
    for supported in [&intel[..], &amd] {
        let hidden = guest_cpuid(supported, host, &settings(1), 0, None);
        assert!(!has_virtualization(&hidden));
        let mut visible = settings(1);
        visible.optional_features.nested_virtualization = Visibility::Visible;
        let visible = guest_cpuid(supported, host, &visible, 0, None);
        assert!(has_virtualization(&visible));

        let [offering, other] = [visible, hidden].map(|cpuid| HostProcessor {
            cpuid,
            arch_capabilities: 0,
            microcode_revision: None,
        });
        assert!(offering.offers_nested_virtualization());
        assert!(!other.offers_nested_virtualization());
    }
}

#[test]
fn shadow_stacks_are_never_seen() {
    let all = u32::MAX;
    let supported = [
        leaf(7, Some(0), [all; 4]),
        leaf(7, Some(1), [all; 4]),
        leaf(0xd, Some(0), [all; 4]),
        leaf(0xd, Some(1), [all; 4]),
        leaf(0xd, Some(2), [all; 4]),
        leaf(0xd, Some(11), [all; 4]),
        leaf(0xd, Some(12), [all; 4]),
    ];
    let guest = guest_cpuid(&supported, host, &settings(1), 0, None);
    let features = answer(&guest, 7, Some(0));
    assert_eq!(features.ecx, !(1 << 7));
    assert_eq!(features.edx & 1 << 20, 0);
    assert_eq!(answer(&guest, 0xd, Some(1)).ecx, !(1 << 11 | 1 << 12));
    for index in [11, 12] {
        assert_eq!(
            answer(&guest, 0xd, Some(index)),
            leaf(0xd, Some(index), [0; 4])
        );
    }
    // The other leaves do not change.
    for (function, index) in [(7, 1), (0xd, 2)] {
        assert_eq!(
            answer(&guest, function, Some(index)),
            leaf(function, Some(index), [all; 4])
        );
    }
}

#[test]
fn a_known_frequency_is_told() {
    let supported = [leaf(0x4000_0000, None, [0x4000_0001, 0, 0, 0])];
    let guest = guest_cpuid(&supported, host, &settings(1), 0, Some(1_996_800));
    assert_eq!(answer(&guest, 0x4000_0000, None).eax, 0x4000_0010);
    let frequencies = answer(&guest, 0x4000_0010, None);
    assert_eq!((frequencies.eax, frequencies.ebx), (1_996_800, 1_000_000));
}

#[test]
fn a_guest_always_fits_the_host_that_it_started_on() {
    for name in [b"GenuineIntel", b"AuthenticAMD"] {
        // The bits that Kiln sets are clear.
        let supported = [
            vendor(name),
            leaf(1, None, [0; 4]),
            leaf(7, Some(0), [0; 4]),
            leaf(0x4000_0001, None, [0; 4]),
            leaf(0x8000_0001, None, [0; 4]),
            leaf(0x8000_0007, None, [0; 4]),
            leaf(0x8000_0008, None, [0x3027, 0, 0, 0]),
        ];
        for max_vcpus in [1, 4, 255] {
            let guest = guest_cpuid(&supported, host, &settings(max_vcpus), 0, Some(2_000_000));
            let guest = ProcessorDescription {
                cpuid: guest,
                arch_capabilities: None,
                microcode_revision: None,
            };
            let host = HostProcessor {
                cpuid: supported.to_vec(),
                arch_capabilities: 0,
                microcode_revision: None,
            };
            assert_eq!(check(&guest, &host), Ok(()));
        }
    }
}

/// Returns an Intel host with AVX-512 and this value of `IA32_ARCH_CAPABILITIES`.
fn avx512_host(arch_capabilities: u64) -> HostProcessor {
    // All feature bits, including those that no processor has yet.
    let all = u32::MAX;
    let part = |index, size, offset| leaf(0xd, Some(index), [size, offset, 0, 0]);
    HostProcessor {
        cpuid: vec![
            vendor(b"GenuineIntel"),
            leaf(1, None, [0x0008_06f8, 0, all, all]),
            leaf(7, Some(0), [2, all, all, all]),
            leaf(7, Some(1), [all; 4]),
            leaf(0xd, Some(0), [0x2e7, 576, 2696, 0]),
            leaf(0xd, Some(1), [0xf, 0, 0, 0]),
            part(2, 256, 576),
            part(5, 64, 1088),
            part(6, 512, 1152),
            part(7, 1024, 1664),
            part(9, 8, 2688),
            leaf(0x14, Some(0), [1, 2, 3, 4]),
            leaf(0x8000_0001, None, [0, 0, all, 0x2c10_0800]),
            leaf(0x8000_0007, None, [0, 0, 0, 1 << 8]),
            leaf(0x8000_0008, None, [0x3034, 0, 0, 0]),
        ],
        arch_capabilities,
        microcode_revision: None,
    }
}

/// Parses a profile.
fn profile(level: CpuLevel) -> CpuProfile {
    CpuProfile {
        level: Some(level),
        ..CpuProfile::default()
    }
}

#[test]
fn a_profile_limits_what_a_guest_sees() {
    let host = avx512_host(u64::MAX);
    let limited = host.limited_to(&profile(CpuLevel::V3)).unwrap();
    let guest = guest_cpuid(&limited.cpuid, self::host, &settings(1), 0, None);
    let more = answer(&guest, 7, Some(0));
    let (avx2, avx512f) = (1 << 5, 1 << 16);
    assert_eq!(more.ebx & (avx2 | avx512f), avx2);
    assert_eq!(answer(&guest, 7, Some(1)).eax, 0);
    // Kiln still adds the information that a hypervisor must provide.
    assert_ne!(answer(&guest, 1, None).ecx & 1 << 31, 0);
    // The extended state ends after the AVX component.
    let state = answer(&guest, 0xd, Some(0));
    assert_eq!((state.eax, state.ecx), (0b111, 832));
    assert_eq!(answer(&guest, 0xd, Some(5)), leaf(0xd, Some(5), [0; 4]));
    assert!(guest.iter().all(|leaf| leaf.function != 0x14));
    // The value contains only bits for which Kiln has a name.
    assert_ne!(limited.arch_capabilities & 1, 0);
    assert_eq!(limited.arch_capabilities & 1 << 63, 0);

    // Only a profile without XSAVE removes the extended state.
    let limited = host.limited_to(&profile(CpuLevel::V2)).unwrap();
    assert!(limited.cpuid.iter().all(|leaf| leaf.function != 0xd));
    let limited = host.limited_to(&CpuProfile::default()).unwrap();
    assert_eq!(limited.features(), host.features());
}

#[test]
fn a_profile_of_another_model_hides_the_microcode_revision() {
    let host = HostProcessor {
        microcode_revision: Some(0x2b),
        ..avx512_host(0)
    };
    let (mut profile, _) = host.profile();
    let limited = host.limited_to(&profile).unwrap();
    assert_eq!(limited.microcode_revision, Some(0x2b));
    let signature = profile.signature.as_mut().unwrap();
    signature.model -= 1;
    let limited = host.limited_to(&profile).unwrap();
    assert_eq!(limited.microcode_revision, None);
}

#[test]
fn a_host_offers_its_own_profile() {
    let host = avx512_host(0b1);
    let (profile, unnamed) = host.profile();
    assert!(!unnamed.is_empty());
    assert_eq!(profile.check(), Ok(()));
    assert_eq!(profile.address_bits, Some(52));
    assert_eq!(profile.signature.unwrap().model, 143);
    let limited = host.limited_to(&profile).unwrap();
    assert_eq!(limited.profile(), (profile, FeatureSet::default()));
}

#[test]
fn a_profile_can_change_the_model_and_the_addresses() {
    let signature = CpuSignature {
        family: 6,
        model: 85,
        stepping: 7,
    };
    let mut profile = CpuProfile {
        signature: Some(signature),
        address_bits: Some(46),
        features: vec!["rsba".to_owned()],
        ..profile(CpuLevel::V2)
    };
    let host = avx512_host(0);
    let limited = host.limited_to(&profile).unwrap();
    assert_eq!(answer(&limited.cpuid, 1, None).eax, 0x0005_0657);
    assert_eq!(answer(&limited.cpuid, 0x8000_0008, None).eax, 0x302e);
    assert_eq!(limited.arch_capabilities, 1 << 2);

    profile.address_bits = Some(53);
    let error = host.limited_to(&profile).unwrap_err();
    let expected = ProfileMismatch::ShorterAddresses {
        profile: 53,
        host: 52,
    };
    assert_eq!(error, expected);
    profile.vendor = Some(CpuVendor::Amd);
    let error = host.limited_to(&profile).unwrap_err();
    assert_eq!(error, ProfileMismatch::OtherVendor);
}

#[test]
fn amd_repeats_the_features_that_are_left() {
    let common = CpuLevel::V2.required();
    let host = HostProcessor {
        cpuid: vec![
            vendor(b"AuthenticAMD"),
            leaf(1, None, [0, 0, u32::MAX, u32::MAX]),
            leaf(0x8000_0001, None, [0, 0, u32::MAX, u32::MAX]),
        ],
        arch_capabilities: 0,
        microcode_revision: None,
    };
    let without_fpu = CpuProfile {
        without: vec!["cx8".to_owned()],
        ..CpuProfile::default()
    };
    assert!(host.features().contains(&common));
    let limited = host.limited_to(&without_fpu).unwrap();
    assert_eq!(answer(&limited.cpuid, 1, None).edx & 1 << 8, 0);
    assert_eq!(answer(&limited.cpuid, 0x8000_0001, None).edx, !(1 << 8));
}
