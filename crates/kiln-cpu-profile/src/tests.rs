//! Tests of profiles.

use proptest::prelude::*;

use super::*;

/// Returns the profile in a JSON document.
fn profile(json: &str) -> CpuProfile {
    serde_json::from_str(json).unwrap()
}

/// Returns a host with these features in addition to those of a level.
fn host(level: CpuLevel, others: &[&str]) -> FeatureSet {
    level.required() | FeatureSet::named(others.iter().copied())
}

/// Returns the names in a set.
fn names(set: &FeatureSet) -> Vec<&'static str> {
    set.names().collect()
}

#[test]
fn a_level_hides_the_features_of_newer_hosts() {
    let v2 = profile(r#"{ "level": "x86-64-v2" }"#);
    let old = host(CpuLevel::V2, &["md_clear", "rdcl_no"]);
    let new = old | host(CpuLevel::V4, &["sha_ni", "vmx"]);
    let on_old = v2.choose(CpuVendor::Intel, &old).unwrap();
    assert_eq!(on_old, old);
    assert_eq!(v2.choose(CpuVendor::Intel, &new), Ok(on_old));

    let v3 = profile(r#"{ "level": "x86-64-v3" }"#);
    let missing = v3.choose(CpuVendor::Intel, &old).unwrap_err();
    let expected = "fma, movbe, xsave, avx, f16c, bmi1, avx2, bmi2, abm";
    assert_eq!(missing.to_string(), expected);
}

#[test]
fn features_can_be_added_and_hidden() {
    let offered = host(CpuLevel::V4, &["sha_ni", "gfni"]);
    let adding = profile(r#"{ "level": "x86-64-v2", "features": ["sha_ni"] }"#);
    let chosen = adding.choose(CpuVendor::Amd, &offered).unwrap();
    assert_eq!(chosen, host(CpuLevel::V2, &["sha_ni"]));

    // Features that depend on a hidden feature are hidden too, and the host need not have it.
    let hiding = profile(r#"{ "level": "x86-64-v4", "without": ["avx512f"] }"#);
    let chosen = hiding.choose(CpuVendor::Intel, &host(CpuLevel::V3, &[]));
    assert_eq!(chosen, Ok(CpuLevel::V3.required()));
    let hiding = profile(r#"{ "without": ["avx"] }"#);
    let chosen = hiding.choose(CpuVendor::Intel, &offered).unwrap();
    let gone = names(&offered.without(&chosen));
    assert!(
        gone.contains(&"avx2") && gone.contains(&"avx512vl"),
        "{gone:?}"
    );
    assert!(names(&chosen).contains(&"sha_ni"));
}

#[test]
fn unnamed_features_are_visible_only_by_default() {
    let unknown = FeatureSet::read(|place| {
        let is_new = matches!(
            place,
            Place::Cpuid {
                function: 7,
                index: Some(1),
                ..
            }
        );
        if is_new { 1 << 30 } else { 0 }
    });
    let text = unknown.to_string();
    assert!(
        text.starts_with("bit 30 of EAX in CPUID 0x7.1, bit 30 of ECX"),
        "{text}"
    );
    let offered = host(CpuLevel::V2, &[]) | unknown;
    let chosen = CpuProfile::default().choose(CpuVendor::Intel, &offered);
    assert_eq!(chosen, Ok(offered));
    let v2 = profile(r#"{ "level": "x86-64-v2" }"#);
    let chosen = v2.choose(CpuVendor::Intel, &offered);
    assert_eq!(chosen, Ok(CpuLevel::V2.required()));
}

#[test]
fn the_extended_state_follows_from_the_features() {
    let state = |components| {
        FeatureSet::read(|place| match place {
            Place::Cpuid {
                function: 0xd,
                index: Some(0),
                register: Register::Eax,
            } => components,
            _ => 0,
        })
    };
    // x87, SSE, AVX, three components of AVX-512, protection keys, and an unknown one.
    let offered = host(CpuLevel::V4, &["pku"]) | state(0x4000_02e7);
    let chosen = |json: &str| profile(json).choose(CpuVendor::Intel, &offered).unwrap();
    let v3 = chosen(r#"{ "level": "x86-64-v3" }"#);
    assert_eq!(v3, CpuLevel::V3.required() | state(0b111));
    let hiding = chosen(r#"{ "without": ["pku"] }"#);
    assert_eq!(hiding & state(u32::MAX), state(0x4000_00e7));
}

#[test]
fn a_profile_is_validated_without_a_host() {
    for (json, expected) in [
        (
            r#"{ "features": ["aes", "aex"] }"#,
            "unknown CPU feature `aex`",
        ),
        (
            r#"{ "features": ["avx2"] }"#,
            "the CPU feature `avx2` requires `avx`",
        ),
        (
            r#"{ "without": ["rsba"] }"#,
            "`rsba` cannot be hidden: it reports a vulnerability to the guest",
        ),
        (r#"{ "address_bits": 32 }"#, "must be from 36 to 52"),
        (
            r#"{ "signature": { "family": 6, "model": 300, "stepping": 1 } }"#,
            "must be from 0 to 255",
        ),
    ] {
        let error = profile(json).check().unwrap_err();
        assert_eq!(error.to_string(), expected, "{json}");
    }
    let fine = r#"{ "level": "x86-64-v3", "features": ["sha_ni"], "without": ["avx"] }"#;
    assert_eq!(profile(fine).check(), Ok(()));
}

#[test]
fn a_common_profile_has_the_shared_features() {
    let host = |model, address_bits, features: &[&str]| CpuProfile {
        signature: Some(CpuSignature {
            family: 6,
            model,
            stepping: 1,
        }),
        address_bits: Some(address_bits),
        ..CpuProfile::of_host(
            CpuVendor::Intel,
            &FeatureSet::named(features.iter().copied()),
        )
    };
    let new = host(
        106,
        52,
        &[
            "fpu", "fxsr", "sse", "sse2", "aes", "sha_ni", "rdcl_no", "mds_no", "vmx",
        ],
    );
    let old = host(
        85,
        46,
        &["fpu", "fxsr", "sse", "sse2", "aes", "rsba", "rdcl_no"],
    );
    let common = CpuProfile::common(&[new.clone(), old.clone()]).unwrap();
    // The guest is reported as vulnerable if one host is.
    assert_eq!(
        common,
        host(
            85,
            46,
            &["fpu", "fxsr", "sse", "sse2", "aes", "rdcl_no", "rsba"]
        )
    );
    assert_eq!(common.check(), Ok(()));
    for host in [&new, &old] {
        let offered = host.listed();
        let chosen = common.choose(CpuVendor::Intel, &offered);
        assert_eq!(chosen, Ok(common.listed()));
    }

    let amd = CpuProfile::of_host(CpuVendor::Amd, &FeatureSet::named(["fpu"]));
    let level = profile(r#"{ "level": "x86-64-v2" }"#);
    for (hosts, expected) in [
        (vec![], NoCommonProfile::NoProfile),
        (vec![new.clone(), amd], NoCommonProfile::DifferentVendors),
        (vec![new, level], NoCommonProfile::NotOfHost { position: 1 }),
    ] {
        assert_eq!(CpuProfile::common(&hosts), Err(expected));
    }
}

proptest! {
    #[test]
    fn a_common_profile_fits_all_hosts(
        hosts in proptest::collection::vec(proptest::collection::vec(0_usize..270, 1..80), 1..5)
    ) {
        let all: Vec<_> = FeatureSet::all_names().collect();
        let names_at = |host: &[usize]| {
            FeatureSet::named(host.iter().filter_map(|index| all.get(*index).copied()))
        };
        // A processor has all dependencies of its features.
        let hosts = hosts.iter().map(|host| {
            let mut set = names_at(host);
            while let Some((_, needed)) = dependencies::first_unmet(&set) {
                set = set | FeatureSet::named([needed]);
            }
            set
        });
        let hosts: Vec<_> = hosts.map(|host| host | FeatureSet::named(["fpu"])).collect();
        let profiles: Vec<_> = hosts
            .iter()
            .map(|host| CpuProfile::of_host(CpuVendor::Intel, host))
            .collect();
        let common = CpuProfile::common(&profiles).unwrap();
        prop_assert_eq!(common.check(), Ok(()));
        for host in &hosts {
            prop_assert_eq!(common.choose(CpuVendor::Intel, host), Ok(common.listed()));
        }
    }
}
