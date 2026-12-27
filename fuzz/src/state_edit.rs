//! Modifications of a machine state in JSON.
//!
//! Random bytes are never a valid state, so a target modifies a valid one.

use arbitrary::{Arbitrary, Result, Unstructured};
use serde_json::Value;

/// A modification of one value.
#[derive(Arbitrary, Debug)]
pub(crate) struct Edit {
    /// The path to the value, as an index at each level. The probability of a value therefore
    /// decreases with the number of its siblings, and long lists contain many similar values.
    path: [u8; 12],
    /// The modification.
    change: Change,
}

/// A modification of a value.
#[derive(Debug)]
enum Change {
    /// Replaces the value at the path by this number, or overwrites digits of a string with it.
    Number {
        /// The number.
        number: Number,
        /// The position in a string.
        position: u16,
    },
    /// Inverts one bit of the value.
    Bit(u16),
    /// Removes the last element of the list at this level of the path.
    Remove(u8),
    /// Duplicates the last element of that list.
    Repeat(u8),
}

/// A number that is likely to reveal a missing check.
#[derive(Clone, Copy, Debug)]
enum Number {
    /// A small number.
    Small(u8),
    /// One of the largest numbers with 8, 16, 32 or 64 bits.
    NearEnd(u8, u8),
    /// A single bit.
    Power(u8),
    /// An arbitrary 32-bit number.
    Any(u32),
}

// A derived enum choice takes four bytes, of which only the first bits matter. A slow fuzzer, such
// as one with complete machines, rarely changes those bits. Each choice here is therefore one byte.

impl<'data> Arbitrary<'data> for Change {
    fn arbitrary(bytes: &mut Unstructured<'data>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=3)? {
            0 => Self::Number {
                number: bytes.arbitrary()?,
                position: bytes.arbitrary()?,
            },
            1 => Self::Bit(bytes.arbitrary()?),
            2 => Self::Remove(bytes.arbitrary()?),
            _ => Self::Repeat(bytes.arbitrary()?),
        })
    }
}

impl<'data> Arbitrary<'data> for Number {
    fn arbitrary(bytes: &mut Unstructured<'data>) -> Result<Self> {
        Ok(match bytes.int_in_range(0..=3)? {
            0 => Self::Small(bytes.arbitrary()?),
            1 => Self::NearEnd(bytes.arbitrary()?, bytes.arbitrary()?),
            2 => Self::Power(bytes.arbitrary()?),
            _ => Self::Any(bytes.arbitrary()?),
        })
    }
}

impl Number {
    /// Returns the number.
    fn value(self) -> u64 {
        match self {
            Self::Small(number) => number.into(),
            Self::NearEnd(size, distance) => {
                (u64::MAX >> (64 - (8 << (size % 4)))).saturating_sub(distance.into())
            }
            Self::Power(bit) => 1 << (bit % 64),
            Self::Any(number) => number.into(),
        }
    }
}

impl Edit {
    /// Applies the modification, if the value supports it.
    pub(crate) fn make(&self, state: &mut Value) {
        match self.change {
            Change::Number { number, position } => {
                set_number(self.end(state), number.value(), position.into());
            }
            Change::Bit(bit) => change_bit(self.end(state), bit),
            Change::Remove(number) => {
                if let Some(list) = self.list(state, number) {
                    list.pop();
                }
            }
            Change::Repeat(number) => {
                if let Some(list) = self.list(state, number) {
                    list.extend(list.last().cloned());
                }
            }
        }
    }

    /// Returns the value at the end of the path.
    fn end<'state>(&self, state: &'state mut Value) -> &'state mut Value {
        self.path
            .iter()
            .fold(state, |value, step| next(value, *step))
    }

    /// Returns one of the lists on the path, if any.
    fn list<'state>(&self, state: &'state mut Value, number: u8) -> Option<&'state mut Vec<Value>> {
        let mut depths = Vec::new();
        let mut value = &mut *state;
        for (depth, step) in self.path.iter().enumerate() {
            if value.is_array() {
                depths.push(depth);
            }
            value = next(value, *step);
        }
        let depth = depths.get(usize::from(number) % depths.len().max(1))?;
        let steps = self.path.iter().take(*depth);
        steps
            .fold(state, |value, step| next(value, *step))
            .as_array_mut()
    }
}

/// Returns a child of the value, or the value itself if it has none.
fn next(value: &mut Value, step: u8) -> &mut Value {
    let count = match &*value {
        Value::Array(values) => values.len(),
        Value::Object(fields) => fields.len(),
        _ => 0,
    };
    if count == 0 {
        return value;
    }
    let index = usize::from(step) % count;
    match value {
        Value::Array(values) => &mut values[index],
        Value::Object(fields) => fields.values_mut().nth(index).unwrap(),
        end => end,
    }
}

/// Replaces a value by this number, or writes its digits into a string.
fn set_number(value: &mut Value, number: u64, position: usize) {
    match value {
        Value::Number(old) => *old = number.into(),
        Value::String(text) => write_digits(text, position, &format!("{number:016x}")),
        _ => {}
    }
}

/// Inverts a bit of a value.
fn change_bit(value: &mut Value, bit: u16) {
    match value {
        Value::Number(old) => *old = (old.as_u64().unwrap_or(0) ^ 1 << (bit % 64)).into(),
        Value::Bool(old) => *old = !*old,
        Value::String(text) => {
            let position = usize::from(bit / 4) % text.len().max(1);
            let old = text.chars().nth(position);
            if let Some(digit) = old.and_then(|digit| digit.to_digit(16)) {
                write_digits(text, position, &format!("{:x}", digit ^ 1 << (bit % 4)));
            }
        }
        _ => {}
    }
}

/// Overwrites digits of a decimal string at this position, or at a lower one if the string is too
/// short.
fn write_digits(text: &mut String, position: usize, digits: &str) {
    if let Some(last) = text.len().checked_sub(digits.len()) {
        let start = position % (last + 1);
        text.replace_range(start..start + digits.len(), digits);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_change_is_made_where_the_way_leads() {
        let state = json!({ "a": [{ "b": 1, "c": "0000" }, { "b": 2, "c": "ffff" }], "d": true });
        let changed = |path: &[u8], change| {
            let mut state = state.clone();
            let mut whole = [0; 12];
            whole[..path.len()].copy_from_slice(path);
            Edit {
                path: whole,
                change,
            }
            .make(&mut state);
            state
        };
        let number = |number| Change::Number {
            number,
            position: 0,
        };
        let largest = changed(&[0, 1, 0], number(Number::NearEnd(1, 1)));
        assert_eq!(largest["a"][1]["b"], 0xfffe);
        assert_eq!(changed(&[0, 0, 1], Change::Bit(1))["a"][0]["c"], "2000");
        assert_eq!(changed(&[1], Change::Bit(0))["d"], false);
        let fewer = changed(&[0, 1, 1], Change::Remove(0));
        assert_eq!(fewer["a"], json!([{ "b": 1, "c": "0000" }]));
        assert_eq!(
            changed(&[0], Change::Repeat(9))["a"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(changed(&[1], Change::Remove(0)), state);
    }
}
