//! The floating-point and vector registers of a vCPU by name, in the format of `xsave`.
//!
//! The first 512 bytes are those of the instruction `fxsave`. The header after them states which
//! parts contain values, and the upper halves of the AVX registers follow. The Intel Software
//! Developer's Manual describes the format in volume 1, chapter 13.

use kiln_hypervisor::ExtendedRegisters;

/// The offset of the set of parts with values (`XSTATE_BV`). KVM ignores the other parts.
const PARTS: usize = 512;

/// The offset of the lower half of a vector register, the first one of 16.
const VECTORS: usize = 160;

/// The offset of the upper half of a vector register. It is the same on all processors.
const UPPER_HALVES: usize = 576;

/// The offset of the floating-point registers. The first one is the top of the stack.
const STACK: usize = 32;

/// The offset of the abridged tags: a bit for each register that is not empty.
const TAGS: usize = 4;

/// The offset of the status word, whose bits 11 to 13 are the number of the register at the top.
const STATUS: usize = 2;

/// The number of floating-point registers.
const STACK_SIZE: usize = 8;

/// The tag of an empty register.
const EMPTY: u16 = 3;

/// A part of the registers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Part {
    /// The floating-point registers.
    FloatingPoint,
    /// The vector registers of SSE.
    Vectors,
    /// The upper halves of the vector registers of AVX.
    UpperHalves,
}

impl Part {
    /// Returns the bit in the set of parts.
    fn bit(self) -> u8 {
        match self {
            Self::FloatingPoint => 1,
            Self::Vectors => 1 << 1,
            Self::UpperHalves => 1 << 2,
        }
    }
}

/// A register, by its place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExtendedRegister {
    /// A register at an offset.
    Field {
        /// The part of the register.
        part: Part,
        /// The offset in bytes.
        offset: usize,
        /// The size in bytes.
        size: usize,
    },
    /// The tag word of the floating-point registers, which the format contains only in part.
    TagWord,
}

/// Returns the register with the name that debuggers use, or `None` for registers of other kinds.
pub(super) fn extended_register(name: &str) -> Option<ExtendedRegister> {
    let field = |part, offset, size| Some(ExtendedRegister::Field { part, offset, size });
    let element = |start: usize, index: &str| {
        let index: usize = index.parse().ok()?;
        index.checked_mul(16)?.checked_add(start)
    };
    match name {
        "fctrl" => return field(Part::FloatingPoint, 0, 2),
        "fstat" => return field(Part::FloatingPoint, STATUS, 2),
        "ftag" => return Some(ExtendedRegister::TagWord),
        "fop" => return field(Part::FloatingPoint, 6, 2),
        "fioff" => return field(Part::FloatingPoint, 8, 4),
        "fiseg" => return field(Part::FloatingPoint, 12, 2),
        "fooff" => return field(Part::FloatingPoint, 16, 4),
        "foseg" => return field(Part::FloatingPoint, 20, 2),
        "mxcsr" => return field(Part::Vectors, 24, 4),
        _ => {}
    }
    if let Some(index) = name.strip_prefix("st") {
        field(Part::FloatingPoint, element(STACK, index)?, 10)
    } else if let Some(index) = name.strip_prefix("xmm") {
        field(Part::Vectors, element(VECTORS, index)?, 16)
    } else {
        let index = name.strip_prefix("ymm")?.strip_suffix('h')?;
        field(Part::UpperHalves, element(UPPER_HALVES, index)?, 16)
    }
}

impl ExtendedRegister {
    /// Returns the value, or `None` if the guest has not enabled the register.
    pub(super) fn value(self, registers: &ExtendedRegisters) -> Option<u128> {
        match self {
            Self::Field { part, offset, size } => {
                if !is_enabled(registers, part) {
                    return None;
                }
                let mut value = [0; 16];
                let bytes = registers.area.get(offset..)?.get(..size)?;
                value.get_mut(..size)?.copy_from_slice(bytes);
                Some(u128::from_le_bytes(value))
            }
            Self::TagWord => tag_word(&registers.area).map(u128::from),
        }
    }

    /// Changes the value. Returns whether this is possible.
    pub(super) fn set_value(self, registers: &mut ExtendedRegisters, value: u128) -> bool {
        let (part, offset, size, value) = match self {
            Self::Field { part, offset, size } => (part, offset, size, value),
            Self::TagWord => (Part::FloatingPoint, TAGS, 1, abridged_tags(value)),
        };
        if !is_enabled(registers, part) {
            return false;
        }
        let value = value.to_le_bytes();
        let (Some(new), Some(parts)) = (value.get(..size), registers.area.get(PARTS)) else {
            return false;
        };
        let parts = parts | part.bit();
        let place = registers.area.get_mut(offset..);
        let Some(place) = place.and_then(|place| place.get_mut(..size)) else {
            return false;
        };
        place.copy_from_slice(new);
        if let Some(place) = registers.area.get_mut(PARTS) {
            *place = parts;
        }
        true
    }
}

/// Returns whether the guest has enabled a part. The first two parts always exist.
fn is_enabled(registers: &ExtendedRegisters, part: Part) -> bool {
    part != Part::UpperHalves || registers.control & u64::from(part.bit()) != 0
}

/// Returns the complete tag word, which has two bits for each register: 0 for a number, 1 for zero,
/// 2 for a special value such as infinity, and 3 for an empty register.
fn tag_word(area: &[u8]) -> Option<u16> {
    let tags = *area.get(TAGS)?;
    let status = area.get(STATUS..)?.first_chunk().copied()?;
    let top = usize::from(u16::from_le_bytes(status) >> 11 & 7);
    let mut word = 0;
    for number in 0..STACK_SIZE {
        let tag = if tags & 1 << number == 0 {
            EMPTY
        } else {
            // The area contains the registers in the order of the stack.
            let position = (number + STACK_SIZE - top) % STACK_SIZE;
            tag_of(area.get(STACK + 16 * position..)?.first_chunk()?)
        };
        word |= tag << (2 * number);
    }
    Some(word)
}

/// Returns the tag of a register that is not empty, by its 64-bit significand and its exponent.
fn tag_of(value: &[u8; 10]) -> u16 {
    let [significand @ .., low, high] = value;
    let exponent = u16::from_le_bytes([*low, *high]) & 0x7fff;
    let significand = u64::from_le_bytes(*significand);
    let is_normal = significand >> 63 == 1;
    match (exponent, significand) {
        (0, 0) => 1,
        (1..=0x7ffe, _) if is_normal => 0,
        _ => 2,
    }
}

/// Returns the bits of the registers that are not empty in a tag word.
fn abridged_tags(word: u128) -> u128 {
    let numbers = 0..STACK_SIZE;
    let used = numbers.filter(|number| word >> (2 * number) & 3 != u128::from(EMPTY));
    used.fold(0, |tags, number| tags | 1 << number)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns registers whose values are zero.
    fn registers(control: u64) -> ExtendedRegisters {
        let area = vec![0; 4096];
        ExtendedRegisters { control, area }
    }

    #[test]
    fn values_are_at_the_places_of_the_format() {
        let mut registers = registers(7);
        for (name, offset, value) in [
            ("fctrl", 0, 0x037f),
            ("st1", 48, 0x3fff_8000_0000_0000_0000),
            ("mxcsr", 24, 0x1f80),
            ("xmm15", 400, 1 << 127 | 5),
            ("ymm15h", 816, 3 << 126 | 7),
        ] {
            let register = extended_register(name).unwrap();
            assert!(register.set_value(&mut registers, value), "{name}");
            assert_eq!(register.value(&registers), Some(value), "{name}");
            let bytes = value.to_le_bytes();
            assert_eq!(registers.area[offset..offset + 2], bytes[..2], "{name}");
        }
        // All three parts now contain values.
        assert_eq!(registers.area[PARTS], 7);
        for name in ["rax", "ymm1", "xmm", "stack", "cs"] {
            assert_eq!(extended_register(name), None, "{name}");
        }
    }

    #[test]
    fn a_guest_without_avx_has_no_upper_halves() {
        let mut registers = registers(3);
        let register = extended_register("ymm0h").unwrap();
        assert_eq!(register.value(&registers), None);
        assert!(!register.set_value(&mut registers, 1));
        assert_eq!(registers.area, vec![0; 4096]);
    }

    #[test]
    fn the_tag_word_describes_each_register() {
        let mut registers = registers(3);
        let mut set = |name, value| {
            let register = extended_register(name).unwrap();
            assert!(register.set_value(&mut registers, value));
        };
        // The stack contains 1.0, zero and infinity, in the registers 5, 6 and 7.
        set("fstat", 5 << 11);
        set("st0", 0x3fff_8000_0000_0000_0000);
        set("st2", 0x7fff_8000_0000_0000_0000);
        set("ftag", 0x03ff);
        assert_eq!(registers.area[TAGS], 0b1110_0000);
        let tags = extended_register("ftag").unwrap();
        assert_eq!(tags.value(&registers), Some(0b1001_0011_1111_1111));
    }
}
