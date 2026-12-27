//! The Hyper-V interface, with which Windows recognises that it runs in a VM.
//!
//! KVM implements a part of the interface of Microsoft's hypervisor. With it, Windows reads the
//! time without a VM exit, replaces busy waiting and interrupts between processors with cheaper
//! operations, and disables its watchdogs, which a paused VM would trigger. The leaves are those of
//! the Hypervisor Top-Level Functional Specification. See decision 0202.
//!
//! The leaves of both interfaces start at the same number. KVM and Linux therefore search for the
//! leaves of KVM in steps of 256. A Linux guest finds both interfaces, and uses the one of KVM.

use kiln_hypervisor::{CpuidLeaf, HYPER_V_INTERFACE, HYPER_V_SIGNATURE, declares_hyper_v};

use crate::x86_64::cpuid_table::CpuidTable;

/// The first leaf of a hypervisor. It contains the highest leaf and the name.
const FIRST: u32 = 0x4000_0000;

/// The distance between the leaves of two interfaces.
const DISTANCE: u32 = 0x100;

/// The highest leaf of the Hyper-V interface.
const LAST: u32 = 0x4000_0005;

/// The name of the hypervisor. A guest must recognise the interface by [`HYPER_V_SIGNATURE`], and
/// not by the name. KVM uses the same name.
const NAME: [u8; 12] = *b"Linux KVM Hv";

/// The version, that of Windows Server 2016: the build number, and the major version.
const VERSION: [u32; 2] = [0x3839, 0x000a_0000];

/// The registers that the guest can use. The specification requires those for hypercalls and for
/// the index of the virtual processor. Without them, Windows ignores the clock page, and each read
/// of the time causes a VM exit.
const REGISTERS: u32 = bits(&[
    0,  // The running time of the virtual processor.
    1,  // The reference counter.
    2,  // The synthetic interrupt controller.
    3,  // The synthetic timers.
    4,  // The local APIC.
    5,  // Hypercalls.
    6,  // The index of the virtual processor.
    7,  // The reset of the machine.
    9,  // The clock page.
    11, // The frequencies of the TSC and of the APIC timer.
]);

/// Other features of the interface.
const FEATURES: u32 = bits(&[
    4,  // Hypercalls with input in vector registers.
    8,  // The registers for the frequencies.
    10, // The registers in which a crashed kernel reports the cause.
    19, // Synthetic timers that raise an interrupt directly.
]);

/// The operations that the guest should prefer.
const RECOMMENDATIONS: u32 = bits(&[
    2,  // The hypercall for a TLB flush on other processors.
    3,  // The registers for the local APIC.
    5,  // No watchdogs, because a virtual processor can be paused.
    9,  // No automatic end of interrupts, which would disable APICv.
    10, // The hypercall for an interrupt to several processors.
    11, // Hypercalls for more than 64 virtual processors.
]);

/// The number of attempts to take a lock before the guest notifies the hypervisor.
const LOCK_ATTEMPTS: u32 = 0xfff;

/// The maximum numbers of virtual and of logical processors, as in KVM.
const MAX_PROCESSORS: [u32; 2] = [1024, 64];

/// Returns a register with these bits.
const fn bits(positions: &[u32]) -> u32 {
    let mut register = 0;
    let mut rest = positions;
    while let [position, others @ ..] = rest {
        register |= 1 << *position;
        rest = others;
    }
    register
}

/// Adds the Hyper-V interface, and moves the leaves of KVM behind it.
pub(super) fn add(table: &mut CpuidTable) {
    table.change_all(|leaf| {
        if (FIRST..FIRST | DISTANCE).contains(&leaf.function) {
            if leaf.function == FIRST {
                leaf.eax |= DISTANCE;
            }
            leaf.function |= DISTANCE;
        }
    });
    let [name_1, name_2, name_3] = [[0, 1, 2, 3], [4, 5, 6, 7], [8, 9, 10, 11]]
        .map(|part| u32::from_le_bytes(part.map(|index: usize| NAME[index])));
    let leaves = [
        (FIRST, [LAST, name_1, name_2, name_3]),
        (HYPER_V_INTERFACE, [HYPER_V_SIGNATURE, 0, 0, 0]),
        (0x4000_0002, [VERSION[0], VERSION[1], 0, 0]),
        (0x4000_0003, [REGISTERS, 0, 0, FEATURES]),
        (0x4000_0004, [RECOMMENDATIONS, LOCK_ATTEMPTS, 0, 0]),
        (LAST, [MAX_PROCESSORS[0], MAX_PROCESSORS[1], 0, 0]),
    ];
    for (function, [eax, ebx, ecx, edx]) in leaves {
        let leaf = CpuidLeaf {
            function,
            index: None,
            eax,
            ebx,
            ecx,
            edx,
        };
        table.replace(function, [leaf]);
    }
}

/// Removes the Hyper-V interface, if the guest has it, and moves the leaves of KVM back. The result
/// can be compared with the processor of a host.
pub(super) fn remove(table: &mut CpuidTable) {
    if !declares_hyper_v(table.leaves()) {
        return;
    }
    (FIRST..=LAST).for_each(|function| table.remove(function));
    table.change_all(|leaf| {
        if (FIRST | DISTANCE..FIRST | DISTANCE << 1).contains(&leaf.function) {
            leaf.function &= !DISTANCE;
            if leaf.function == FIRST {
                leaf.eax &= !DISTANCE;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a leaf with this content in EAX.
    fn leaf(function: u32, eax: u32) -> CpuidLeaf {
        CpuidLeaf {
            function,
            index: None,
            eax,
            ebx: 7,
            ecx: 8,
            edx: 9,
        }
    }

    #[test]
    fn the_leaves_of_kvm_move() {
        let kvm = [
            leaf(1, 5),
            leaf(FIRST, 0x4000_0010),
            leaf(0x4000_0001, 0x0100_7efb),
            leaf(0x4000_0010, 2_000_000),
            leaf(0x8000_0000, 6),
        ];
        let mut table = CpuidTable::new(&kvm);
        add(&mut table);
        let eax = |function| table.answer(function, None).map(|leaf| leaf.eax);
        assert_eq!(eax(1), Some(5));
        assert_eq!(eax(FIRST), Some(LAST));
        assert_eq!(eax(0x4000_0001), Some(HYPER_V_SIGNATURE));
        assert_eq!(eax(0x4000_0100), Some(0x4000_0110));
        assert_eq!(eax(0x4000_0101), Some(0x0100_7efb));
        assert_eq!(eax(0x4000_0110), Some(2_000_000));
        assert_eq!(eax(0x8000_0000), Some(6));
        let name = table.answer(FIRST, None).unwrap();
        assert_eq!(name.ebx.to_le_bytes(), *b"Linu");
        assert_eq!(name.edx.to_le_bytes(), *b"M Hv");
        remove(&mut table);
        assert_eq!(table.into_leaves(), kvm);
    }

    #[test]
    fn a_guest_without_the_interface_stays_unchanged() {
        let kvm = [leaf(FIRST, 0x4000_0001), leaf(0x4000_0001, 0x0100_7efb)];
        let mut table = CpuidTable::new(&kvm);
        remove(&mut table);
        assert_eq!(table.into_leaves(), kvm);
    }

    #[test]
    fn windows_finds_what_it_requires() {
        // `AccessHypercallMsrs` and `AccessVpIndex`, which the specification requires, and
        // `AccessPartitionReferenceTsc`, the clock page.
        assert_eq!(REGISTERS & 0x260, 0x260);
        assert_eq!((REGISTERS, FEATURES), (0xaff, 0x8_0510));
        assert_eq!(RECOMMENDATIONS, 0xe2c);
    }
}
