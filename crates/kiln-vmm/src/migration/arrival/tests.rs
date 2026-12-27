//! Tests with a source that offers a VM without having one.

use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_migration::DepartingVm;
use serde_json::{Value, json};

use super::*;

/// Offers a VM with this processor to a destination on this host. Returns the code of its refusal.
fn offer(processor: &Value) -> String {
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
    let outline = serde_json::to_vec(&outline).unwrap();
    let offered = DepartingVm::offer(&source, &source, &outline);
    let code = destination.join().unwrap().to_string();
    // The refusal is the answer to the outline, so the source has not sent any memory.
    let MigrationError::Refused(refusal) = offered.unwrap_err() else {
        unreachable!("the destination has not refused the VM");
    };
    assert_eq!(refusal.code, code);
    code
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
    assert_eq!(offer(&processor), expected);
}
