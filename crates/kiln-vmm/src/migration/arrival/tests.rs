//! Tests with a source that offers a VM without having one.

mod copied_overlays;

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use std::{fs, thread};

use kiln_error_codes::ErrorCode;
use kiln_hypervisor::{Hypervisor, Vcpu};
use kiln_kvm::Kvm;
use kiln_migration::{DepartingVm, Offer};
use serde_json::{Value, json};

use super::*;

/// Offers a VM with this processor and this counter frequency to a destination on this host.
/// Returns the code of its refusal, or `None` if the destination has accepted the VM.
fn offer(processor: &Value, counter_hz: Option<u64>) -> Option<String> {
    let spec = json!({ "boot": { "kernel": "/unused" } });
    offer_spec(&spec, processor, counter_hz, || {})
}

/// Like [`offer`], but with this spec. If the destination accepts the VM, `after_acceptance` is
/// called before the end of the connection.
fn offer_spec(
    spec: &Value,
    processor: &Value,
    counter_hz: Option<u64>,
    after_acceptance: impl FnOnce(),
) -> Option<String> {
    let (source, destination) = UnixStream::pair().unwrap();
    let outline = json!({
        "kiln": "1.2.3",
        "architecture": ARCH,
        "spec": spec,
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
        Ok(_) => {
            after_acceptance();
            None
        }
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

/// Returns whether a destination refuses a VM whose final spec differs from that in the outline by
/// this change. The state is that of a released version, and is refused before its first use.
#[cfg(target_arch = "x86_64")]
fn is_damaged_by(change: impl FnOnce(&mut VmSpec)) -> bool {
    let saved = include_bytes!("../../../tests/snapshots/1.0/full/state");
    let (description, mut state) = read_machine(&saved[..], Path::new(STATE_FILE)).unwrap();
    let present = |id: &str| json!({ "id": id, "path": "/proc/self/exe", "read_only": true });
    let spec = json!({
        "name": "web",
        "boot": { "kernel": "/unused" },
        "memory": state.spec.memory,
        "disks": [present("disk0"), present("disk1")],
        "serial": { "output": "none" },
    });
    state.spec = VmSpec::from_value(spec).unwrap();
    let outline = json!({
        "kiln": "1.2.3",
        "architecture": ARCH,
        "spec": state.spec,
        "processor": { "cpuid": [], "arch_capabilities": null },
    });
    let outline = serde_json::from_value(outline).unwrap();
    let contents = Contents::prepare(&outline, &PassedFiles::default()).unwrap();
    change(&mut state.spec);
    let mut sent = Vec::new();
    kiln_snapshot::write_state(&mut sent, &description, &state).unwrap();
    let arrived = contents.into_vm(&sent, &SpecOverrides::default(), Provisions::default());
    matches!(
        arrived,
        Err(RestoreError::Migration(MigrationError::Damaged(_)))
    )
}

#[cfg(target_arch = "x86_64")]
#[test]
fn the_final_state_needs_only_the_checked_resources() {
    assert!(!is_damaged_by(|_| {}));
    assert!(!is_damaged_by(|spec| drop(spec.disks.remove(0))));
    assert!(is_damaged_by(
        |spec| spec.disks[1].path = "/etc/shadow".into()
    ));
    assert!(is_damaged_by(|spec| spec.disks[1].read_only = false));
    assert!(is_damaged_by(|spec| spec.disks[1].id = Some("disk2".into())));
    assert!(is_damaged_by(|spec| {
        spec.lifecycle.panic_dump = Some("/etc/passwd".into());
    }));
}

/// Returns whether this process has a mapping of `mebibytes` whose pages are all allocated.
fn has_resident_mapping(mebibytes: u64) -> bool {
    let maps = fs::read_to_string("/proc/self/smaps").unwrap();
    maps.split("\nSize:").skip(1).any(|mapping| {
        let mut lines = mapping.lines();
        let kibibytes = |text: &str| text.trim().strip_suffix(" kB")?.parse::<u64>().ok();
        let size = lines.next().and_then(kibibytes).unwrap();
        let resident = lines.find_map(|line| line.strip_prefix("Rss:"));
        // Linux can merge an adjacent buffer into the mapping.
        let expected = mebibytes << 10;
        (expected..expected + 1024).contains(&size)
            && resident.and_then(kibibytes).unwrap() >= expected
    })
}

#[test]
#[ignore = "needs a lab host"]
fn prefaulted_memory_is_allocated_during_the_transfer() {
    let spec = json!({
        "boot": { "kernel": "/unused" },
        "memory": { "size": "278MiB", "prefault": true },
    });
    // The source sends nothing after the acceptance.
    let refusal = offer_spec(&spec, &own_processor(), None, || {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !has_resident_mapping(278) {
            assert!(Instant::now() < deadline, "the memory is not allocated");
            thread::sleep(Duration::from_millis(10));
        }
    });
    assert_eq!(refusal, None);
}
