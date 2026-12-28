//! The hash of a file name, by which the index of a directory is sorted.
//!
//! Linux calls the function `half_md4`: MD4 with half of its rounds and message words, of which one
//! word is the hash. Nothing relies on its cryptographic properties.

use zerocopy::little_endian::U32;

/// The number of bytes that change the state at once.
const PART_SIZE: usize = 32;

/// The initial state of MD4, for a filesystem without a seed.
const INITIAL_STATE: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];

/// The largest hash. Linux uses the next even number for the end of a directory.
const MAX_HASH: u32 = 0xffff_fffc;

/// A round: the words of the message in the order of their use, the constant that is added to them,
/// and the rotations of four consecutive steps.
type Round = ([usize; 8], u32, [u32; 4]);

/// The three rounds.
const ROUNDS: [Round; 3] = [
    ([0, 1, 2, 3, 4, 5, 6, 7], 0, [3, 7, 11, 19]),
    ([1, 3, 5, 7, 0, 2, 4, 6], 0x5a82_7999, [3, 5, 9, 13]),
    ([3, 7, 2, 6, 1, 5, 0, 4], 0x6ed9_eba1, [3, 9, 11, 15]),
];

/// Returns the hash of a name with at most 255 bytes. `seed` is a field of the superblock. The
/// lowest bit of the hash is zero.
pub(super) fn name_hash(name: &[u8], seed: &[u8; 16]) -> u32 {
    let seed: [U32; 4] = zerocopy::transmute!(*seed);
    let mut state = seed.map(U32::get);
    if state == [0; 4] {
        state = INITIAL_STATE;
    }
    let mut rest = name;
    while !rest.is_empty() {
        mix(&mut state, &message(rest));
        rest = rest.get(PART_SIZE..).unwrap_or_default();
    }
    let [_, hash, _, _] = state;
    (hash & !1).min(MAX_HASH)
}

/// Returns the message for the first bytes of the rest of a name. The bytes are signed numbers, as
/// the flags of the superblock specify. The length of the rest fills the unused bytes.
fn message(rest: &[u8]) -> [u32; 8] {
    let length = u8::try_from(rest.len()).unwrap_or(u8::MAX);
    let padding = u32::from_le_bytes([length; 4]);
    let mut message = [padding; 8];
    for (word, bytes) in message.iter_mut().zip(rest.chunks(4)) {
        *word = bytes.iter().fold(padding, |word, byte| {
            let byte = i32::from(byte.cast_signed()).cast_unsigned();
            (word << 8).wrapping_add(byte)
        });
    }
    message
}

/// Changes the state with a message.
fn mix(state: &mut [u32; 4], message: &[u32; 8]) {
    let [mut a, mut b, mut c, mut d] = *state;
    for (number, (order, constant, rotations)) in ROUNDS.iter().enumerate() {
        for (index, rotation) in order.iter().zip(rotations.iter().cycle()) {
            let combined = match number {
                0 => d ^ (b & (c ^ d)),
                1 => (b & c).wrapping_add((b ^ c) & d),
                _ => b ^ c ^ d,
            };
            // Every index is below 8.
            let word = message.get(*index).copied().unwrap_or(0);
            let sum = a
                .wrapping_add(combined)
                .wrapping_add(word)
                .wrapping_add(*constant);
            (a, b, c, d) = (d, sum.rotate_left(*rotation), b, c);
        }
    }
    for (word, change) in state.iter_mut().zip([a, b, c, d]) {
        *word = word.wrapping_add(change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected values are from `debugfs -R "dx_hash -h half_md4 -s SEED NAME"`.
    #[test]
    fn a_hash_is_that_of_e2fsprogs() {
        let seed = std::array::from_fn(|index| u8::try_from(index).unwrap());
        let long = |byte: &str, length| byte.repeat(length);
        for (name, expected) in [
            ("a".to_owned(), 0x0a2f_a3a0),
            ("hello".to_owned(), 0xaf3d_0524),
            (long("x", 32), 0x69bc_108c),
            (long("y", 33), 0x0385_60be),
            // Bytes over 127.
            ("naïve-ÿ".to_owned(), 0xe2c7_89d4),
            (long("z", 255), 0xd35f_5100),
        ] {
            assert_eq!(name_hash(name.as_bytes(), &seed), expected, "{name}");
        }
        assert_eq!(name_hash(&[b'z'; 255], &[0; 16]), 0x3b4d_55ea);
    }
}
