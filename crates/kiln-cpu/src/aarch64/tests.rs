//! Tests with real vCPUs.

use kiln_hypervisor::VcpuStart;
use kiln_kvm::Kvm;

use super::*;

/// Returns the profile in which the guest lacks these features.
fn without(names: &[&str]) -> CpuProfile {
    CpuProfile {
        architecture: CpuArchitecture::Aarch64,
        without: names.iter().map(|name| (*name).to_owned()).collect(),
        ..CpuProfile::default()
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_host_supports_its_own_profile() {
    let host = HostProcessor::read(&Kvm::open().unwrap()).unwrap();
    let (profile, unnamed) = host.profile();
    println!("{profile:?}, unnamed: {unnamed}");
    assert_eq!(profile.check(), Ok(()));
    assert!(profile.features.iter().any(|name| name == "atomics"));
    let limited = host.limited_to(&profile).unwrap();
    assert!(limited.changes.is_empty() || !unnamed.is_empty());

    let mut other = profile;
    other.midr = Some(MainId::new(1));
    let error = host.limited_to(&other).unwrap_err();
    assert!(
        matches!(error, ProfileMismatch::OtherModel { .. }),
        "{error}"
    );
    let error = host.limited_to(&CpuProfile::default()).unwrap_err();
    assert_eq!(error, ProfileMismatch::OtherArchitecture);
}

#[test]
#[ignore = "needs a lab host"]
fn a_limited_vm_lacks_the_features_in_all_vcpus() {
    let kvm = Kvm::open().unwrap();
    let vm = kvm.create_vm().unwrap();
    let vcpus = [0, 1].map(|index| vm.create_vcpu(index).unwrap());
    for vcpu in &vcpus {
        vcpu.initialise(VcpuStart::Running).unwrap();
    }
    let host = HostProcessor::of_new_vcpu(&*vm, &*vcpus[0]).unwrap();
    let hidden = ["sha512", "atomics"];
    let profile = CpuProfile {
        address_bits: Some(36),
        ..without(&hidden)
    };
    host.limited_to(&profile)
        .unwrap()
        .apply(&*vcpus[0])
        .unwrap();

    let guest = ProcessorFeatures::of_new_vcpu(&*vcpus[1]).unwrap();
    let host = host.offered;
    let missing = host
        .registers
        .features()
        .without(guest.registers.features());
    let missing: Vec<_> = missing.names().collect();
    assert_eq!(missing, ["sha512", "atomics"]);
    assert_eq!(guest.address_bits(), 36);

    // The host can continue the guest, but a host without the features cannot continue a guest of
    // the other one.
    let saved = ProcessorDescription::of_saved_vcpu(&vcpus[0].state().unwrap());
    let new = ProcessorDescription::of_new_vcpu(&*vcpus[0]).unwrap();
    assert_eq!(saved, new);
    assert_eq!(host.check(&saved), Ok(()));
    let other = kvm.create_vm().unwrap();
    let vcpu = other.create_vcpu(0).unwrap();
    vcpu.initialise(VcpuStart::Running).unwrap();
    let error = guest
        .check(&ProcessorDescription::of_new_vcpu(&*vcpu).unwrap())
        .unwrap_err();
    let expected = ArmFeatureSet::named(hidden);
    assert_eq!(error, UnfitProcessor::Lacks(expected));
}

#[test]
fn a_profile_can_hide_scalable_vectors() {
    let list = |names: &[&str]| CpuProfile {
        features: names.iter().map(|name| (*name).to_owned()).collect(),
        ..without(&[])
    };
    assert!(offers_scalable_vectors(&without(&[])));
    assert!(offers_scalable_vectors(&without(&["aes"])));
    assert!(!offers_scalable_vectors(&without(&["sve"])));
    assert!(offers_scalable_vectors(&list(&["aes", "sve"])));
    assert!(!offers_scalable_vectors(&list(&["aes"])));
}

#[test]
#[ignore = "needs a lab host"]
fn a_feature_that_kvm_cannot_hide_is_an_error() {
    let mut host = HostProcessor::read(&Kvm::open().unwrap()).unwrap();
    // An old host kernel, on which no register is writable.
    host.writable = WritableFeatures::none();
    let error = host.limited_to(&without(&["sha1"])).unwrap_err();
    let hidden = ArmFeatureSet::named(["sha1"]);
    assert_eq!(error, ProfileMismatch::NotHidden(hidden));
}
