//! The size of physical addresses: the field `PARANGE` of `ID_AA64MMFR0_EL1`.

/// The mask of the field.
const FIELD: u64 = 0xf;

/// The values of the field with their sizes in bits, in ascending order.
const SIZES: [(u64, u32); 8] = [
    (0, 32),
    (1, 36),
    (2, 40),
    (3, 42),
    (4, 44),
    (5, 48),
    (6, 52),
    (7, 56),
];

/// Returns the size in bits. An unknown value counts as the largest known size.
#[must_use]
pub fn arm_address_bits(register: u64) -> u32 {
    let mut sizes = SIZES.iter().rev();
    let known = sizes.find(|(value, _)| *value <= register & FIELD);
    known.map_or(0, |(_, bits)| *bits)
}

/// Returns the value of the register with addresses of at most `most` bits. The sizes have steps,
/// so the result can be smaller than the maximum.
#[must_use]
pub fn limit_arm_addresses(register: u64, most: u32) -> u64 {
    if arm_address_bits(register) <= most {
        return register;
    }
    let mut sizes = SIZES.iter().rev();
    let largest = sizes.find(|(_, bits)| *bits <= most);
    register & !FIELD | largest.map_or(0, |(value, _)| *value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_selects_the_next_smaller_size() {
        assert_eq!(arm_address_bits(0xabc5), 48);
        assert_eq!(arm_address_bits(0xf), 56);
        assert_eq!(limit_arm_addresses(0xabc5, 48), 0xabc5);
        assert_eq!(limit_arm_addresses(0xf, 56), 0xf);
        assert_eq!(limit_arm_addresses(0xabc5, 52), 0xabc5);
        assert_eq!(limit_arm_addresses(0xabc5, 47), 0xabc4);
        assert_eq!(limit_arm_addresses(0xabc5, 36), 0xabc1);
    }
}
