//! Proofs about the addresses with which a guest reaches the configuration spaces.

use super::*;

/// The size of the configuration space of a function.
const SPACE_SIZE: u64 = 4096;

/// Every address in the ECAM range leads to the register that the PCI specification defines, or to
/// none.
#[kani::proof]
fn every_ecam_address_has_one_register() {
    let offset: u64 = kani::any();
    let Some(target) = ConfigurationMemory::target(offset) else {
        kani::cover!(
            offset < ConfigurationMemory::ADDRESSES.size,
            "another function"
        );
        return;
    };
    let (slot, register) = target.parts();
    assert!(register < SPACE_SIZE);
    let space = ConfigurationMemory::address_of(slot).as_u64();
    let start = ConfigurationMemory::ADDRESSES.start;
    assert_eq!(space + register, start + offset);
    assert!(offset < ConfigurationMemory::ADDRESSES.size);
    kani::cover!(slot.number() == 31, "the last slot");
}

/// The ports lead only to registers in the first 256 bytes of a function, whatever address the
/// guest writes.
#[kani::proof]
#[kani::unwind(2)]
fn the_ports_reach_only_the_first_registers() {
    let ports = ConfigurationPorts::new(Arc::new(PciBus::without_functions()), kani::any());
    let port = kani::any();
    if let Some(target) = ports.target(port) {
        let (slot, register) = target.parts();
        assert!(register < 256);
        assert_eq!(register % 4, port % 4);
        kani::cover!(slot.number() == 31 && register == 255, "the last register");
    }
    // The code that drops the bus is too large for the verifier.
    std::mem::forget(ports);
}
