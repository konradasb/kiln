//! Tests of aarch64 profiles.

use std::collections::HashSet;

use proptest::prelude::*;

use super::feature_table::FEATURES;
use super::*;
use crate::{CpuArchitecture, CpuProfile, NoCommonProfile, ProfileError};

/// Returns the profile in a JSON document.
fn profile(json: &str) -> CpuProfile {
    serde_json::from_str(json).unwrap()
}

/// Returns the features with these names.
fn set(names: &[&str]) -> ArmFeatureSet {
    ArmFeatureSet::named(names.iter().copied())
}

/// Returns the features in one register that has this value.
fn features_in(register: ArmIdRegister, value: u64) -> ArmFeatureSet {
    ArmFeatureSet::read(|other| if other == register { value } else { 0 })
}

#[test]
fn the_table_is_consistent() {
    let names: HashSet<_> = ArmFeatureSet::all_names().collect();
    assert_eq!(names.len(), FEATURES.len());
    assert!(FEATURES.len() <= 128, "a set has 128 bits");
    for feature in FEATURES {
        let fixed = feature.register.fixed_fields();
        assert!(!fixed.contains(&feature.shift), "{}", feature.name);
        assert!((1..=15).contains(&feature.least) && feature.shift.is_multiple_of(4));
    }
    let fields = |feature: &feature_table::ArmFeature| (feature.register, feature.shift);
    for pair in FEATURES.windows(2) {
        assert!(fields(&pair[0]) != fields(&pair[1]) || pair[0].least < pair[1].least);
    }
}

#[test]
fn a_field_contains_the_features_of_its_lower_values() {
    let register = ArmIdRegister::Instructions0;
    // AES with PMULL, SHA1, SHA2 with SHA512, CRC32 and atomics.
    let value = 0x0021_2120;
    let expected = ["aes", "pmull", "sha1", "sha2", "sha512", "crc32", "atomics"];
    assert_eq!(features_in(register, value), set(&expected));

    let hidden = set(&["sha1", "sha2", "aes", "crc32"]);
    let limited = hidden.limit(register, value, UnnamedFeatures::Hidden);
    assert_eq!(limited, 0x0001_1110);
}

#[test]
fn unnamed_features_are_visible_only_without_a_list() {
    let register = ArmIdRegister::Instructions2;
    // WFXT at a later version, an unnamed feature, and a fixed field.
    let value = 0x3 | 0x1 << 60 | 0x5 << 12;
    let offered = features_in(register, value);
    assert_eq!(offered, set(&["wfxt"]));
    let limit = |set: ArmFeatureSet, unnamed| set.limit(register, value, unnamed);
    assert_eq!(limit(offered, UnnamedFeatures::Visible), value);
    assert_eq!(limit(offered, UnnamedFeatures::Hidden), 0x2 | 0x5 << 12);
    let none = ArmFeatureSet::default();
    assert_eq!(limit(none, UnnamedFeatures::Visible), 0x1 << 60 | 0x5 << 12);
}

#[test]
fn a_profile_selects_features() {
    let offered = set(&["aes", "pmull", "sha1", "sha3", "bti"]);
    let exact = profile(r#"{ "architecture": "aarch64", "features": ["aes", "bti"] }"#);
    assert_eq!(exact.check(), Ok(()));
    assert_eq!(exact.choose_on_arm(offered), Ok(set(&["aes", "bti"])));
    let missing = exact.choose_on_arm(set(&["aes"])).unwrap_err();
    assert_eq!(missing.to_string(), "bti");

    // The higher values of the same field are hidden too.
    let hiding = profile(r#"{ "architecture": "aarch64", "without": ["aes"] }"#);
    let expected = set(&["sha1", "sha3", "bti"]);
    assert_eq!(hiding.choose_on_arm(offered), Ok(expected));
}

#[test]
fn errors_name_the_cause() {
    let error = |json: &str| profile(json).check().unwrap_err();
    let unmet = error(r#"{ "architecture": "aarch64", "features": ["pmull"] }"#);
    let expected = "the CPU feature `pmull` requires `aes`";
    assert_eq!(unmet.to_string(), expected);

    let other = error(r#"{ "features": ["aes", "sha3"] }"#);
    assert!(
        matches!(
            other,
            ProfileError::FeatureOfOtherArchitecture { position: 1, .. }
        ),
        "{other:?}"
    );
    let expected = "`sha3` is a CPU feature of aarch64, and the profile is for x86-64";
    assert_eq!(other.to_string(), expected);
    for json in [
        r#"{ "architecture": "aarch64", "level": "x86-64-v2" }"#,
        r#"{ "architecture": "aarch64", "vendor": "amd" }"#,
        r#"{ "midr": "0x413fd0c1" }"#,
    ] {
        let error = error(json);
        assert!(
            matches!(error, ProfileError::FieldOfOtherArchitecture { .. }),
            "{error:?}"
        );
    }
    let unknown = error(r#"{ "architecture": "aarch64", "without": ["sve9"] }"#);
    assert!(
        matches!(unknown, ProfileError::UnknownFeature { .. }),
        "{unknown:?}"
    );
}

#[test]
fn only_hosts_with_the_same_processor_have_a_common_profile() {
    let host =
        |midr, bits, names: &[&str]| CpuProfile::of_arm_host(MainId::new(midr), bits, set(names));
    let first = host(0x413f_d0c1, 48, &["aes", "pmull", "crc32"]);
    let second = host(0x413f_d0c1, 40, &["aes", "crc32", "bti"]);
    let common = CpuProfile::common(&[first.clone(), second]).unwrap();
    assert_eq!(common, host(0x413f_d0c1, 40, &["aes", "crc32"]));
    assert_eq!(common.check(), Ok(()));

    let other = host(0x413f_d401, 48, &["aes"]);
    let error = CpuProfile::common(&[first.clone(), other]).unwrap_err();
    assert_eq!(error, NoCommonProfile::DifferentModels);
    let intel = profile(r#"{ "vendor": "intel", "features": ["aes"] }"#);
    let error = CpuProfile::common(&[first, intel]).unwrap_err();
    assert_eq!(error, NoCommonProfile::DifferentArchitectures);
}

#[test]
fn a_profile_of_aarch64_has_a_stable_document() {
    let host = CpuProfile::of_arm_host(MainId::new(0x000f_0000), 40, set(&["aes"]));
    let json = serde_json::to_string(&host).unwrap();
    let expected =
        r#"{"architecture":"aarch64","features":["aes"],"midr":"0x000f0000","address_bits":40}"#;
    assert_eq!(json, expected);
    assert_eq!(profile(&json), host);
    // The number of digits in sysfs.
    let long = profile(r#"{ "architecture": "aarch64", "midr": "0x00000000000f0000" }"#);
    assert_eq!(long.midr, host.midr);
    // The upper half of the register is reserved.
    assert_eq!(
        MainId::of_register(0xffff_ffff_000f_0000),
        MainId::new(0x000f_0000)
    );
    for invalid in ["413fd0c1", "0x", "0x+1", "0x1413fd0c1"] {
        let json = format!(r#"{{ "midr": "{invalid}" }}"#);
        assert!(
            serde_json::from_str::<CpuProfile>(&json).is_err(),
            "{invalid}"
        );
    }
    assert_eq!(CpuArchitecture::default(), profile("{}").architecture);
}

proptest! {
    #[test]
    fn a_limited_register_has_exactly_the_chosen_features(
        value: u64,
        chosen: u128,
        position in 0..ArmIdRegister::ALL.len(),
    ) {
        let register = ArmIdRegister::ALL[position];
        let offered = features_in(register, value);
        let names = ArmFeatureSet::all_names().enumerate();
        let hidden = names.filter(|(position, _)| chosen & 1 << position == 0);
        let hidden = ArmFeatureSet::named(hidden.map(|(_, name)| name)).with_dependents();
        let wanted = offered.without(hidden);
        for unnamed in [UnnamedFeatures::Hidden, UnnamedFeatures::Visible] {
            let limited = wanted.limit(register, value, unnamed);
            prop_assert_eq!(features_in(register, limited), wanted);
            // A second application changes nothing.
            prop_assert_eq!(wanted.limit(register, limited, unnamed), limited);
        }
    }
}
