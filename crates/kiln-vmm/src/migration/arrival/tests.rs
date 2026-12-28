//! Tests with a source that offers a VM without having one.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::{Hypervisor, Kvm, Vcpu};
use kiln_migration::{DepartingVm, Offer};
use serde_json::{Value, json};

use super::*;

/// Offers a VM with this processor and this counter frequency to a destination on this host.
/// Returns the code of its refusal, or `None` if the destination has accepted the VM.
fn offer(processor: &Value, counter_hz: Option<u64>) -> Option<String> {
    let (source, destination) = UnixStream::pair().unwrap();
    let outline = json!({
        "kiln": "1.2.3",
        "architecture": ARCH,
        "spec": { "boot": { "kernel": "/unused" } },
        "processor": processor,
    });
    let destination = thread::spawn(move || {
        let arriving = ArrivingVm::receive(OwnedFd::from(destination).into()).unwrap();
        arriving.take(Provisions::default()).unwrap_err().code()
    });
    let offer = Offer {
        outline: serde_json::to_vec(&outline).unwrap(),
        counter_hz,
    };
    // The refusal is the answer to the offer, so the source has not sent any memory.
    let refusal = match DepartingVm::offer(&source, &source, &offer) {
        Ok(_) => None,
        Err(MigrationError::Refused(refusal)) => Some(refusal.code),
        Err(error) => panic!("the destination has not answered: {error}"),
    };
    // The end of the connection cancels an accepted migration.
    drop(source);
    let code = destination.join().unwrap();
    let expected = refusal
        .clone()
        .unwrap_or(ErrorCode::MigrationInterrupted.to_string());
    assert_eq!(code.to_string(), expected);
    refusal
}

/// Returns the first vCPU of a new VM.
fn new_vcpu() -> Box<dyn Vcpu> {
    let vm = Kvm::open().unwrap().create_vm().unwrap();
    vm.create_vcpu(0).unwrap()
}

/// Returns the processor of a new guest on this host.
fn own_processor() -> Value {
    let vcpu = new_vcpu();
    #[cfg(target_arch = "x86_64")]
    let processor = {
        let host = kiln_cpu::HostProcessor::read(&Kvm::open().unwrap()).unwrap();
        let hidden = kiln_cpu::Visibility::Hidden;
        let settings = kiln_cpu::CpuSettings {
            max_vcpus: 1,
            optional_features: kiln_cpu::OptionalFeatures {
                performance_counters: hidden,
                nested_virtualization: hidden,
                hyper_v: hidden,
            },
        };
        kiln_cpu::describe(&*vcpu, &host, &settings, 0).unwrap()
    };
    #[cfg(target_arch = "aarch64")]
    let processor = {
        vcpu.initialise(kiln_hypervisor::VcpuStart::Running)
            .unwrap();
        kiln_cpu::ProcessorDescription::of_new_vcpu(&*vcpu).unwrap()
    };
    serde_json::to_value(processor).unwrap()
}

/// Returns the frequency of the counters of a new guest on this host.
fn own_counter_hz() -> u64 {
    #[cfg(target_arch = "x86_64")]
    let hz = u64::from(new_vcpu().tsc_khz().unwrap()) * 1000;
    #[cfg(target_arch = "aarch64")]
    let hz = kiln_hypervisor::counter_frequency();
    hz
}

/// Returns whether this host can give the counters of a guest this frequency.
fn can_provide(hz: u64) -> bool {
    #[cfg(target_arch = "x86_64")]
    let can_provide = {
        let khz = u32::try_from(hz / 1000).unwrap();
        new_vcpu().set_tsc_khz(khz).is_ok()
    };
    #[cfg(target_arch = "aarch64")]
    let can_provide = hz == own_counter_hz();
    can_provide
}

#[test]
#[ignore = "needs a lab host"]
fn an_unsuitable_processor_is_refused_before_the_transfer() {
    // No host has all features of leaf 1.
    #[cfg(target_arch = "x86_64")]
    let processor = {
        let leaf = kiln_hypervisor::CpuidLeaf {
            function: 1,
            index: None,
            eax: 0,
            ebx: 0,
            ecx: u32::MAX,
            edx: u32::MAX,
        };
        json!({ "cpuid": [leaf], "arch_capabilities": null })
    };
    // No host has this model.
    #[cfg(target_arch = "aarch64")]
    let processor = json!([[kiln_hypervisor::RegisterId::MAIN_ID, 1]]);
    let expected = ErrorCode::StateNotRestorable.to_string();
    assert_eq!(offer(&processor, None), Some(expected));
}

#[test]
#[ignore = "needs a lab host"]
fn an_unsuitable_counter_is_refused_before_the_transfer() {
    let processor = own_processor();
    let own = own_counter_hz();
    // Kiln 1.0 does not announce the frequency.
    assert_eq!(offer(&processor, None), None);
    assert_eq!(offer(&processor, Some(own)), None);
    // An x86-64 host with TSC scaling can provide this frequency, and other hosts cannot.
    let lower = own / 4 * 3;
    let expected = (!can_provide(lower)).then(|| ErrorCode::StateNotRestorable.to_string());
    println!("the answer to another frequency is {expected:?}");
    assert_eq!(offer(&processor, Some(lower)), expected);
}
