//! Hexadecimal numbers and bytes of the protocol.

/// The digits.
const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Returns the two digits of a byte.
pub(crate) fn digits(byte: u8) -> [u8; 2] {
    let digit = |value: u8| DIGITS.get(usize::from(value)).copied().unwrap_or(b'0');
    [digit(byte >> 4), digit(byte & 0xf)]
}

/// Returns bytes as text.
pub(crate) fn encode(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|byte| digits(*byte)).collect()
}

/// Returns the bytes of a text, or `None` if it is invalid.
pub(crate) fn decode(text: &[u8]) -> Option<Vec<u8>> {
    let (pairs, []) = text.as_chunks::<2>() else {
        return None;
    };
    let byte = |[high, low]: &[u8; 2]| Some(value(*high)? << 4 | value(*low)?);
    pairs.iter().map(byte).collect()
}

/// Returns the value of a number with 1 to 16 digits, or `None` if it is invalid.
pub(crate) fn number(text: &[u8]) -> Option<u64> {
    if !(1..=16).contains(&text.len()) {
        return None;
    }
    let mut digits = text.iter();
    digits.try_fold(0, |number, digit| {
        Some(number << 4 | u64::from(value(*digit)?))
    })
}

/// Returns the value of a digit.
fn value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(digit.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(digit.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_bytes_have_one_representation() {
        assert_eq!(number(b"ffffffff81000000"), Some(0xffff_ffff_8100_0000));
        assert_eq!(number(b"1F"), Some(0x1f));
        for wrong in [&b""[..], b"11112222333344445", b"g", b"-1"] {
            assert_eq!(number(wrong), None);
        }
        assert_eq!(encode(&[0, 0xa5]), b"00a5");
        assert_eq!(decode(b"00A5"), Some(vec![0, 0xa5]));
        assert_eq!(decode(b"00a"), None);
        assert_eq!(decode(b"0x"), None);
    }
}
