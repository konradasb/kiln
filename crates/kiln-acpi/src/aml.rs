//! Encoder for the subset of the ACPI Machine Language (AML) that Kiln uses.
//!
//! AML is a sequence of operations. An operation has an opcode of one or two bytes, followed by its
//! operands. The namespace of Kiln consists of named objects, registers and a few methods.

use crate::{AcpiError, Registers};

/// `Scope`: opens an existing scope.
const SCOPE: u8 = 0x10;

/// `Name`: defines a named object.
const NAME: u8 = 0x08;

/// `Device`: defines a device.
const DEVICE: [u8; 2] = [0x5b, 0x82];

/// The prefix of a zero-terminated string.
const TEXT: u8 = 0x0d;

/// `Buffer`: an array of bytes.
const BUFFER: u8 = 0x11;

/// The prefix of a 32-bit integer.
const INTEGER: u8 = 0x0c;

/// `Package`: a list of fixed size.
const LIST: u8 = 0x12;

/// The prefix of an 8-bit integer.
const BYTE: u8 = 0x0a;

/// `Method`: defines a method.
const METHOD: u8 = 0x14;

/// `If`: executes code conditionally.
const IF: u8 = 0xa0;

/// `LEqual`: compares two values.
const EQUAL: u8 = 0x93;

/// `Arg0`: the first argument of a method.
const FIRST_ARGUMENT: u8 = 0x68;

/// `Notify`: sends an event to the driver of a device.
const NOTIFY: u8 = 0x86;

/// `Store`: writes a value to an object.
const STORE: u8 = 0x70;

/// `And`: the bits that are set in both operands.
const AND: u8 = 0x7b;

/// The absent target of an operation, whose result is used directly.
const NO_TARGET: u8 = 0x00;

/// `Local0`: the first variable of a method.
const FIRST_VARIABLE: u8 = 0x60;

/// `OperationRegion`: defines an address range with registers.
const REGION: [u8; 2] = [0x5b, 0x80];

/// The address space of the memory.
const MEMORY: u8 = 0x00;

/// The address space of the I/O ports.
const IO_PORTS: u8 = 0x01;

/// The prefix of a 16-bit integer.
const WORD: u8 = 0x0b;

/// `Field`: defines registers in an address range.
const FIELD: [u8; 2] = [0x5b, 0x81];

/// `Return`: ends a method with a result.
const RETURN: u8 = 0xa4;

/// The start of a path from the root of the namespace.
const ROOT: u8 = 0x5c;

/// The prefix of a path with several names, before their number.
const MULTIPLE_NAMES: u8 = 0x2f;

/// The number of length bits in the first byte of a multi-byte length.
const FIRST_LENGTH_BITS: usize = 4;

/// The size of registers, which the guest accesses with one instruction.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Width {
    /// 8 bits.
    Byte,
    /// 32 bits.
    DoubleWord,
}

impl Width {
    /// Returns the encoding of the access.
    fn access(self) -> u8 {
        match self {
            Self::Byte => 1,
            Self::DoubleWord => 3,
        }
    }

    /// Returns the number of bits. The encoding of a number below 64 is the number itself.
    fn bits(self) -> u8 {
        match self {
            Self::Byte => 8,
            Self::DoubleWord => 32,
        }
    }
}

/// The smallest content size that requires a multi-byte length.
const LONG_CONTENT: usize = 63;

/// Returns a scope with these definitions. The path starts with a backslash.
pub(crate) fn scope(path: &str, content: &[u8]) -> Vec<u8> {
    package(&[SCOPE], &[path.as_bytes(), content].concat())
}

/// Returns a device with these definitions.
pub(crate) fn device(name: &str, content: &[u8]) -> Vec<u8> {
    package(&DEVICE, &[name.as_bytes(), content].concat())
}

/// Returns the definition of a named string.
pub(crate) fn text(name: &str, text: &str) -> Vec<u8> {
    [&[NAME], name.as_bytes(), &[TEXT], text.as_bytes(), &[0]].concat()
}

/// Returns the definition of a named buffer.
pub(crate) fn buffer(name: &str, bytes: &[u8]) -> Vec<u8> {
    // All buffers of Kiln are far smaller than 4 GiB.
    let size = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    let content = [&[INTEGER][..], &size.to_le_bytes(), bytes].concat();
    let buffer = package(&[BUFFER], &content);
    [&[NAME], name.as_bytes(), &buffer].concat()
}

/// Returns the definition of a named address, a package of the lower and the upper half.
pub(crate) fn address(name: &str, address: u64) -> Vec<u8> {
    let [a, b, c, d, high @ ..] = address.to_le_bytes();
    let halves = [&[2, INTEGER, a, b, c, d, INTEGER][..], &high].concat();
    [&[NAME], name.as_bytes(), &package(&[LIST], &halves)].concat()
}

/// Returns the definition of a named package of two integers.
pub(crate) fn pair(name: &str, integers: [u8; 2]) -> Vec<u8> {
    let [first, second] = integers;
    let list = package(&[LIST], &[2, BYTE, first, BYTE, second]);
    [&[NAME], name.as_bytes(), &list].concat()
}

/// Returns the definition of a named list of lists with four integers.
pub(crate) fn table(name: &str, rows: &[[u32; 4]]) -> Vec<u8> {
    let row = |row: &[u32; 4]| {
        let integers = row.iter().flat_map(|number| {
            let [a, b, c, d] = number.to_le_bytes();
            [INTEGER, a, b, c, d]
        });
        package(
            &[LIST],
            &std::iter::once(4).chain(integers).collect::<Vec<_>>(),
        )
    };
    // The tables of Kiln have at most one row for each PCI slot.
    let count = u8::try_from(rows.len()).unwrap_or(u8::MAX);
    let rows = std::iter::once(vec![count]).chain(rows.iter().map(row));
    let list = package(&[LIST], &rows.collect::<Vec<_>>().concat());
    [&[NAME], name.as_bytes(), &list].concat()
}

/// Returns the definition of a named integer.
pub(crate) fn integer(name: &str, number: u32) -> Vec<u8> {
    let number = number.to_le_bytes();
    [&[NAME], name.as_bytes(), &[INTEGER], &number].concat()
}

/// Returns the definition of consecutive registers. The address range itself also has a name.
pub(crate) fn registers(
    name: &str,
    location: Registers,
    width: Width,
    registers: &[&str],
) -> Result<Vec<u8>, AcpiError> {
    let (Registers::Ports(range) | Registers::Memory(range)) = location;
    let out_of_reach = |_| AcpiError::AddressOutOfReach {
        device: "the hotplug registers",
        address: range.start,
    };
    let start = match location {
        Registers::Ports(_) => {
            let port = u16::try_from(range.start).map_err(out_of_reach)?;
            [&[IO_PORTS, WORD][..], &port.to_le_bytes()].concat()
        }
        Registers::Memory(_) => {
            let address = u32::try_from(range.start).map_err(out_of_reach)?;
            [&[MEMORY, INTEGER][..], &address.to_le_bytes()].concat()
        }
    };
    let size = u8::try_from(range.size).map_err(out_of_reach)?;
    let region = [&REGION[..], name.as_bytes(), &start, &[BYTE, size]];
    let mut fields = [name.as_bytes(), &[width.access()]].concat();
    for register in registers {
        fields.extend(register.as_bytes());
        fields.push(width.bits());
    }
    Ok([region.concat(), package(&FIELD, &fields)].concat())
}

/// Returns code that copies a register to a variable of the method, from 0 to 7.
pub(crate) fn load(register: &str, variable: u8) -> Vec<u8> {
    [&[STORE], register.as_bytes(), &[FIRST_VARIABLE + variable]].concat()
}

/// Returns code that writes a number to a register.
pub(crate) fn store_integer(number: u32, register: &str) -> Vec<u8> {
    let number = number.to_le_bytes();
    [&[STORE, INTEGER], &number[..], register.as_bytes()].concat()
}

/// Returns code that ends the method with this result.
pub(crate) fn return_integer(number: u32) -> Vec<u8> {
    [&[RETURN, INTEGER][..], &number.to_le_bytes()].concat()
}

/// Returns code that calls a method without arguments. The path starts at the root, and has at most
/// 255 names.
pub(crate) fn call(path: &[&str]) -> Vec<u8> {
    let count = u8::try_from(path.len()).unwrap_or(u8::MAX);
    [&[ROOT, MULTIPLE_NAMES, count], path.concat().as_bytes()].concat()
}

/// Returns code that runs only if a variable of the method has the bits of `mask`.
pub(crate) fn if_bit_is_set(variable: u8, mask: u32, code: &[u8]) -> Vec<u8> {
    let mask = mask.to_le_bytes();
    let condition = [
        &[AND, FIRST_VARIABLE + variable, INTEGER],
        &mask[..],
        &[NO_TARGET],
    ];
    package(&[IF], &[&condition.concat(), code].concat())
}

/// Returns a method with a number of arguments from 0 to 7.
pub(crate) fn method(name: &str, arguments: u8, code: &[u8]) -> Vec<u8> {
    package(&[METHOD], &[name.as_bytes(), &[arguments], code].concat())
}

/// Returns code that sends an event to the driver of a device. The guest resolves the name in the
/// scope of the code and the enclosing scopes.
pub(crate) fn notify(device: &str, event: u8) -> Vec<u8> {
    [&[NOTIFY], device.as_bytes(), &[BYTE, event]].concat()
}

/// Returns code that runs only if the first argument of the method equals `number`.
pub(crate) fn if_first_argument_is(number: u8, code: &[u8]) -> Vec<u8> {
    let condition = [EQUAL, FIRST_ARGUMENT, BYTE, number];
    package(&[IF], &[&condition, code].concat())
}

/// Returns an operation whose operands are preceded by their length.
fn package(operation: &[u8], content: &[u8]) -> Vec<u8> {
    [operation, &length(content.len()), content].concat()
}

/// Returns the encoded length (`PkgLength`) of content with this size. The length includes the
/// length field itself.
///
/// A length below 64 is encoded in one byte. Otherwise, the highest two bits of the first byte
/// contain the number of additional bytes, from one to three, and its lowest four bits those of the
/// length.
fn length(content: usize) -> Vec<u8> {
    if content < LONG_CONTENT {
        return low_bytes(content + 1, 1);
    }
    let fits = |more: &usize| content + 1 + more < 1 << (FIRST_LENGTH_BITS + 8 * more);
    // Three additional bytes are sufficient for 256 MiB, far more than any namespace of Kiln.
    let more = (1..3).find(fits).unwrap_or(3);
    let length = content + 1 + more;
    let first = (length % (1 << FIRST_LENGTH_BITS)) | (more << 6);
    [
        low_bytes(first, 1),
        low_bytes(length >> FIRST_LENGTH_BITS, more),
    ]
    .concat()
}

/// Returns the lowest `count` bytes of a number.
fn low_bytes(number: usize, count: usize) -> Vec<u8> {
    number.to_le_bytes().into_iter().take(count).collect()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Decodes a length. Returns the length and the size of its encoding.
    fn read_length(bytes: &[u8]) -> (usize, usize) {
        let more = usize::from(bytes[0] >> 6);
        if more == 0 {
            return (bytes[0].into(), 1);
        }
        let high = (0..more).map(|index| usize::from(bytes[1 + index]) << (4 + 8 * index));
        (high.sum::<usize>() + usize::from(bytes[0] & 0xf), 1 + more)
    }

    proptest! {
        #[test]
        fn a_length_counts_itself(content in prop_oneof![0..5000_usize, 0..(1_usize << 28) - 4]) {
            let bytes = length(content);
            prop_assert_eq!(read_length(&bytes), (content + bytes.len(), bytes.len()));
        }
    }

    #[test]
    fn a_length_has_no_more_bytes_than_it_needs() {
        for (content, size) in [(62, 1), (63, 2), (4093, 2), (4094, 3)] {
            assert_eq!(length(content).len(), size, "{content}");
        }
    }

    #[test]
    fn a_device_is_as_the_compiler_of_acpica_has_it() {
        // Device (COM1) { Name (_HID, "PNP0501") }
        let expected = b"\x5b\x82\x13COM1\x08_HID\x0dPNP0501\0";
        assert_eq!(device("COM1", &text("_HID", "PNP0501")), expected);
        // Name (_S5, Package () { 0x05, 0x05 })
        assert_eq!(
            pair("_S5_", [5; 2]),
            b"\x08_S5_\x12\x06\x02\x0a\x05\x0a\x05"
        );
        // Method (_EVT, 1) { Notify (PWRB, 0x80) }
        assert_eq!(
            method("_EVT", 1, &notify("PWRB", 0x80)),
            b"\x14\x0d_EVT\x01\x86PWRB\x0a\x80"
        );
        // If (LEqual (Arg0, 0x05)) { Notify (PWRB, 0x80) }
        assert_eq!(
            if_first_argument_is(5, &notify("PWRB", 0x80)),
            b"\xa0\x0c\x93\x68\x0a\x05\x86PWRB\x0a\x80"
        );
        // Name (ADDR, Package () { 0xfeb01000, 0x00000001 })
        assert_eq!(
            address("ADDR", 0x1_feb0_1000),
            b"\x08ADDR\x12\x0c\x02\x0c\x00\x10\xb0\xfe\x0c\x01\x00\x00\x00"
        );
    }
}
