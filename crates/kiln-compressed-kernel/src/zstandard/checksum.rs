//! The checksum of a frame: the lower half of the hash XXH64 of the output.

use kiln_units::ByteSize;

/// The size of the input that is processed at once.
const STRIPE: usize = 32;

/// The prime numbers of the algorithm.
const PRIMES: [u64; 5] = [
    0x9e37_79b1_85eb_ca87,
    0xc2b2_ae3d_27d4_eb4f,
    0x1656_67b1_9e37_79f9,
    0x85eb_ca77_c2b2_ae63,
    0x27d4_eb2f_1656_67c5,
];

/// The hash of the previous input.
#[derive(Clone, Debug)]
pub(super) struct Checksum {
    /// The state of each 8-byte lane of a stripe.
    lanes: [u64; 4],
    /// The start of an incomplete stripe.
    rest: Vec<u8>,
    /// The number of bytes in all complete stripes.
    hashed: u64,
}

impl Default for Checksum {
    fn default() -> Self {
        let [first, second, ..] = PRIMES;
        Self {
            lanes: [first.wrapping_add(second), second, 0, first.wrapping_neg()],
            rest: Vec::with_capacity(STRIPE),
            hashed: 0,
        }
    }
}

impl Checksum {
    /// Adds input.
    pub(super) fn update(&mut self, mut bytes: &[u8]) {
        if !self.rest.is_empty() {
            let missing = STRIPE.saturating_sub(self.rest.len()).min(bytes.len());
            let (start, end) = bytes.split_at(missing);
            self.rest.extend_from_slice(start);
            bytes = end;
            if let Some(stripe) = self.rest.first_chunk().copied() {
                self.add_stripe(&stripe);
                self.rest.clear();
            }
        }
        let (stripes, rest) = bytes.as_chunks();
        for stripe in stripes {
            self.add_stripe(stripe);
        }
        self.rest.extend_from_slice(rest);
    }

    /// Adds a complete stripe.
    fn add_stripe(&mut self, stripe: &[u8; STRIPE]) {
        for (lane, bytes) in self.lanes.iter_mut().zip(stripe.as_chunks().0) {
            *lane = round(*lane, u64::from_le_bytes(*bytes));
        }
        self.hashed = self.hashed.wrapping_add(32);
    }

    /// Returns the checksum of all input.
    pub(super) fn finish(&self) -> u32 {
        let [prime_1, prime_2, prime_3, prime_4, prime_5] = PRIMES;
        let mut hash = if self.hashed == 0 {
            prime_5
        } else {
            let rotated = self.lanes.iter().zip([1, 7, 12, 18]);
            let sum = rotated.fold(0_u64, |sum, (lane, bits)| {
                sum.wrapping_add(lane.rotate_left(bits))
            });
            self.lanes.iter().fold(sum, |hash, lane| {
                let hash = hash ^ round(0, *lane);
                hash.wrapping_mul(prime_1).wrapping_add(prime_4)
            })
        };
        let rest = ByteSize::from_usize(self.rest.len()).as_u64();
        hash = hash.wrapping_add(self.hashed).wrapping_add(rest);
        let (words, rest) = self.rest.as_chunks();
        for word in words {
            hash ^= round(0, u64::from_le_bytes(*word));
            hash = hash.rotate_left(27).wrapping_mul(prime_1);
            hash = hash.wrapping_add(prime_4);
        }
        let (halves, rest) = rest.as_chunks();
        for half in halves {
            hash ^= u64::from(u32::from_le_bytes(*half)).wrapping_mul(prime_1);
            hash = hash.rotate_left(23).wrapping_mul(prime_2);
            hash = hash.wrapping_add(prime_3);
        }
        for byte in rest {
            hash ^= u64::from(*byte).wrapping_mul(prime_5);
            hash = hash.rotate_left(11).wrapping_mul(prime_1);
        }
        hash = (hash ^ hash >> 33).wrapping_mul(prime_2);
        hash = (hash ^ hash >> 29).wrapping_mul(prime_3);
        hash ^= hash >> 32;
        let [a, b, c, d, ..] = hash.to_le_bytes();
        u32::from_le_bytes([a, b, c, d])
    }
}

/// Mixes a word of the input into the state of a lane.
fn round(lane: u64, word: u64) -> u64 {
    let [prime_1, prime_2, ..] = PRIMES;
    lane.wrapping_add(word.wrapping_mul(prime_2))
        .rotate_left(31)
        .wrapping_mul(prime_1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the checksum of `bytes`, added in two parts.
    fn checksum(bytes: &[u8], split: usize) -> u32 {
        let mut checksum = Checksum::default();
        let (start, end) = bytes.split_at(split);
        checksum.update(start);
        checksum.update(end);
        checksum.finish()
    }

    #[test]
    fn checksums_match_the_reference_implementation() {
        // From the end of files that `zstd --check` has created.
        let bytes: Vec<u8> = (0..=255).collect();
        for (length, expected) in [
            (0, 0x51d8_e999),
            (1, 0xdb05_2768),
            (14, 0xbbfc_1d45),
            (32, 0x16ff_32b4),
            (100, 0x3216_6597),
            (256, 0x06cd_904b),
        ] {
            for split in 0..=length {
                assert_eq!(checksum(&bytes[..length], split), expected, "{length}");
            }
        }
    }
}
