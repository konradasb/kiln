//! The records of a pax header, which have the form `LENGTH KEY=VALUE\n`.

use std::collections::BTreeMap;

use super::entry::Timestamp;
use super::sparse::{PaxSparse, Segment};
use super::{TarError, sparse};

/// The start of the key of an extended attribute. The rest of the key is its name.
const ATTRIBUTE_PREFIX: &[u8] = b"SCHILY.xattr.";

/// The records that have a meaning for an image.
#[derive(Debug, Default)]
pub(super) struct PaxRecords {
    /// The path of the file.
    pub(super) path: Option<Vec<u8>>,
    /// The target of a link.
    pub(super) target: Option<Vec<u8>>,
    /// The size of the content in the archive.
    pub(super) size: Option<u64>,
    /// The ID of the user.
    pub(super) user: Option<u32>,
    /// The ID of the group.
    pub(super) group: Option<u32>,
    /// The time of the last modification.
    pub(super) modified: Option<Timestamp>,
    /// The values of the extended attributes, by their names. A header can contain about 50,000
    /// names, so the search for a repeated one must be fast.
    pub(super) attributes: BTreeMap<Vec<u8>, Vec<u8>>,
    /// The properties of a sparse file.
    pub(super) sparse: Option<PaxSparse>,
}

impl PaxRecords {
    /// Reads the records of a header.
    pub(super) fn read(mut content: &[u8]) -> Result<Self, TarError> {
        let mut records = Self::default();
        while !content.is_empty() {
            let (record, rest) = split_record(content).ok_or(TarError::Record)?;
            content = rest;
            let separator = record.iter().position(|byte| *byte == b'=');
            let (key, value) = separator
                .and_then(|separator| record.split_at_checked(separator))
                .and_then(|(key, value)| Some((key, value.split_first()?.1)))
                .ok_or(TarError::Record)?;
            records.add_record(key, value)?;
        }
        Ok(records)
    }

    /// Adds a record. One without a value cancels an earlier one.
    fn add_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), TarError> {
        if let Some(name) = key.strip_prefix(ATTRIBUTE_PREFIX) {
            // An attribute can have an empty value.
            self.attributes.insert(name.to_vec(), value.to_vec());
            return Ok(());
        }
        match key {
            b"path" => self.path = name(value)?,
            b"linkpath" => self.target = name(value)?,
            b"size" => self.size = optional(value, decimal)?,
            b"uid" => self.user = optional(value, id)?,
            b"gid" => self.group = optional(value, id)?,
            b"mtime" => self.modified = optional(value, time)?,
            _ => {
                if let Some(key) = key.strip_prefix(b"GNU.sparse.") {
                    self.add_sparse_record(key, value)?;
                }
            }
        }
        Ok(())
    }

    /// Adds a record of a sparse file.
    fn add_sparse_record(&mut self, key: &[u8], value: &[u8]) -> Result<(), TarError> {
        let sparse = self.sparse.get_or_insert_default();
        let number = || decimal(value).ok_or(TarError::SparseMap);
        match key {
            b"major" => sparse.is_map_in_content = number()? == 1,
            b"name" => sparse.path = name(value)?,
            b"size" | b"realsize" => sparse.size = number()?,
            b"offset" => sparse.start_segment(number()?)?,
            b"numbytes" => sparse.end_segment(number()?)?,
            // The file is one hole.
            b"map" if value.is_empty() => sparse.map = Vec::new(),
            b"map" => {
                sparse.map = value
                    .split(|byte| *byte == b',')
                    .map(|number| decimal(number).ok_or(TarError::SparseMap))
                    .collect::<Result<Vec<_>, _>>()
                    .and_then(|numbers| sparse::pairs(&numbers))?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl PaxSparse {
    /// Starts a segment at a position in the file.
    fn start_segment(&mut self, offset: u64) -> Result<(), TarError> {
        if self.offset.replace(offset).is_some() {
            return Err(TarError::SparseMap);
        }
        Ok(())
    }

    /// Ends a segment with its length.
    fn end_segment(&mut self, length: u64) -> Result<(), TarError> {
        let offset = self.offset.take().ok_or(TarError::SparseMap)?;
        self.map.push(Segment { offset, length });
        Ok(())
    }
}

/// Returns the first record without its length and its line break, and the rest.
fn split_record(content: &[u8]) -> Option<(&[u8], &[u8])> {
    let digits = content.iter().position(|byte| *byte == b' ')?;
    let length = usize::try_from(decimal(content.get(..digits)?)?).ok()?;
    let (record, rest) = content.split_at_checked(length)?;
    let record = record.get(digits.checked_add(1)?..)?;
    Some((record.strip_suffix(b"\n")?, rest))
}

/// Reads a path, which must not contain a zero.
fn name(value: &[u8]) -> Result<Option<Vec<u8>>, TarError> {
    if value.contains(&0) {
        return Err(TarError::Record);
    }
    Ok((!value.is_empty()).then(|| value.to_vec()))
}

/// Reads a value that can be empty.
fn optional<T>(value: &[u8], read: fn(&[u8]) -> Option<T>) -> Result<Option<T>, TarError> {
    if value.is_empty() {
        return Ok(None);
    }
    read(value).map(Some).ok_or(TarError::Record)
}

/// Reads a decimal number.
pub(super) fn decimal(digits: &[u8]) -> Option<u64> {
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    str::from_utf8(digits).ok()?.parse().ok()
}

/// Reads the ID of a user or a group.
fn id(digits: &[u8]) -> Option<u32> {
    decimal(digits)?.try_into().ok()
}

/// Reads a time, such as `1700000000.123456789` or `-1.5`.
fn time(value: &[u8]) -> Option<Timestamp> {
    let (is_negative, value) = match value.strip_prefix(b"-") {
        Some(rest) => (true, rest),
        None => (false, value),
    };
    let mut parts = value.splitn(2, |byte| *byte == b'.');
    let seconds = i64::try_from(decimal(parts.next()?)?).ok()?;
    let fraction = parts.next().unwrap_or_default();
    if !fraction.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Further digits are below a nanosecond.
    let digits = fraction.iter().chain(std::iter::repeat(&b'0')).take(9);
    let nanoseconds = digits.fold(0_u32, |number, digit| {
        // Nine digits are always below 2³².
        number.wrapping_mul(10).wrapping_add((digit - b'0').into())
    });
    let timestamp = match (is_negative, nanoseconds) {
        (false, _) => Timestamp {
            seconds,
            nanoseconds,
        },
        (true, 0) => Timestamp {
            seconds: seconds.checked_neg()?,
            nanoseconds: 0,
        },
        (true, _) => Timestamp {
            seconds: seconds.checked_neg()?.checked_sub(1)?,
            nanoseconds: 1_000_000_000_u32.checked_sub(nanoseconds)?,
        },
    };
    Some(timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_has_nanoseconds() {
        for (value, seconds, nanoseconds) in [
            (&b"1700000000"[..], 1_700_000_000, 0),
            (b"1.5", 1, 500_000_000),
            (b"1.0000000019", 1, 1),
            (b"-1", -1, 0),
            (b"-1.25", -2, 750_000_000),
        ] {
            let expected = Timestamp {
                seconds,
                nanoseconds,
            };
            assert_eq!(time(value), Some(expected), "{value:?}");
        }
        for value in [&b"-"[..], b"1.x", b"1,5", b"99999999999999999999"] {
            assert_eq!(time(value), None, "{value:?}");
        }
    }

    #[test]
    fn records_are_read() {
        let content = b"16 path=a=b\nc/d\n11 uid=100\n30 SCHILY.xattr.user.name=v\0v\n";
        let records = PaxRecords::read(content).unwrap();
        assert_eq!(records.path.as_deref(), Some(&b"a=b\nc/d"[..]));
        assert_eq!(records.user, Some(100));
        assert_eq!(records.attributes[&b"user.name"[..]], b"v\0v");
        let records = PaxRecords::read(b"9 path=a\n8 path=\n").unwrap();
        assert_eq!(records.path, None);
    }

    /// GNU tar can write the records in both orders.
    #[test]
    fn the_name_of_a_sparse_file_is_not_its_path_in_the_archive() {
        let name = "28 GNU.sparse.name=dir/file\n";
        let path = "33 path=dir/GNUSparseFile.1/file\n";
        for content in [format!("{name}{path}"), format!("{path}{name}")] {
            let records = PaxRecords::read(content.as_bytes()).unwrap();
            let sparse = records.sparse.unwrap();
            assert_eq!(sparse.path.as_deref(), Some(&b"dir/file"[..]));
        }
    }

    #[test]
    fn the_last_value_of_an_attribute_is_used() {
        let content = b"25 SCHILY.xattr.user.a=1\n25 SCHILY.xattr.user.a=2\n";
        let records = PaxRecords::read(content).unwrap();
        assert_eq!(
            records.attributes,
            [(b"user.a".to_vec(), b"2".to_vec())].into()
        );
    }

    /// The time must not grow with the square of the number of names.
    #[test]
    fn a_header_can_contain_many_attributes() {
        let records = (100_000..140_000).map(|number| format!("24 SCHILY.xattr.{number}=\n"));
        let content: String = records.collect();
        let records = PaxRecords::read(content.as_bytes()).unwrap();
        assert_eq!(records.attributes.len(), 40_000);
    }

    #[test]
    fn invalid_records_are_refused() {
        for content in [
            &b"5"[..],
            b"0 a=b\n",
            b"99 a=b\n",
            b"6 a=b ",
            b"5 ab\n",
            b"-6 a=b\n",
            b"9 path=\0\n",
            b"18446744073709551616 a=b\n",
        ] {
            let error = PaxRecords::read(content).unwrap_err();
            assert!(matches!(error, TarError::Record), "{content:?}");
        }
    }
}
