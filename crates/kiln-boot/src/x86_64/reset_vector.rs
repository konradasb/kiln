//! The code at the reset vector of the processor, which resets the machine.
//!
//! A PC has its firmware there. Linux jumps to this address as one of its methods to restart a
//! machine. It is the default method for machines that have hardware-reduced ACPI but no EFI
//! services, like that of Kiln. Without code at the address, the guest would hang.

use kiln_memory::GuestMemory;
use kiln_units::GuestAddress;

use crate::BootError;

/// The address of the reset vector in real mode (`ffff:0000`). Only 16 bytes of the first MiB
/// follow.
const RESET_VECTOR: GuestAddress = GuestAddress::new(0xf_fff0);

/// The register that resets the machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResetRegister {
    /// The I/O port.
    pub port: u16,
    /// The value that causes the reset.
    pub value: u8,
}

/// Writes code to the reset vector that writes to this register.
pub(super) fn write(memory: &GuestMemory, register: ResetRegister) -> Result<(), BootError> {
    let [low, high] = register.port.to_le_bytes();
    #[rustfmt::skip]
    let code = [
        0xba, low, high,      // mov dx, port
        0xb0, register.value, // mov al, value
        0xee,                 // out dx, al
        0xf4,                 // hlt
        0xeb, 0xfd,           // jmp to the hlt
    ];
    Ok(memory.write_bytes(RESET_VECTOR, &code)?)
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, x86_64_layout};
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn the_code_fits_below_1_mib() {
        let layout = x86_64_layout(ByteSize::from_mib(2));
        let memory = GuestMemory::new(&layout, Backing::Private).unwrap();
        let register = ResetRegister {
            port: 0x1234,
            value: 0xfe,
        };
        write(&memory, register).unwrap();
        let mut found = [0; 16];
        memory.read_bytes(RESET_VECTOR, &mut found).unwrap();
        assert_eq!(found[..6], [0xba, 0x34, 0x12, 0xb0, 0xfe, 0xee]);
        assert_eq!(found[9..], [0; 7]);
    }
}
