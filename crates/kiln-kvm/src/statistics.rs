//! The binary statistics of KVM for a vCPU, which Linux provides since version 5.14.
//!
//! A read returns a header, the descriptions of all statistics and their values. The descriptions
//! make the format independent of the kernel version: a new statistic needs no change in Kiln.

use std::fs::File;
use std::io;
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileExt;
use std::time::Duration;

use kvm_ioctls::VcpuFd;
use vmm_sys_util::ioctl::ioctl;

use kiln_hypervisor::{HypervisorError, Statistic, StatisticValue, StatisticsSource};

/// `KVM_GET_STATS_FD`: returns a file with the statistics.
const GET_STATISTICS_FILE: libc::c_ulong = 0xaece;

/// The maximum size of the statistics. Linux 7.0 has about 5 KiB for a vCPU.
const MAX_SIZE: usize = 1 << 20;

/// The size of the description of a statistic without its name.
const DESCRIPTION_SIZE: usize = 16;

/// The bits of the flags with the kind of a statistic.
const KIND_MASK: u32 = 0xf;
/// A sum, which only increases.
const KIND_CUMULATIVE: u32 = 0;
/// A histogram whose bucket sizes are powers of two.
const KIND_LOGARITHMIC_HISTOGRAM: u32 = 4;

/// The bits of the flags with the unit and the base of its exponent.
const UNIT_MASK: u32 = 0xff0;
/// A number of events.
const UNIT_NONE: u32 = 0;
/// Seconds, with a decimal exponent.
const UNIT_SECONDS: u32 = 0x20;

/// The exponent of nanoseconds.
const NANOSECONDS: i16 = -9;

/// The file with the statistics of a vCPU.
#[derive(Debug)]
pub(super) struct StatisticsFile(File);

impl StatisticsFile {
    /// Opens the statistics of a vCPU. KVM accepts this request only while the vCPU is not running.
    /// Returns `None` if the kernel does not support it.
    #[expect(unsafe_code, reason = "`kvm-ioctls` does not support this request")]
    pub(super) fn open(vcpu: &VcpuFd) -> Option<Self> {
        // SAFETY: the descriptor belongs to a vCPU, for which KVM defines this request. It has no
        // argument, and does not access the memory of this process.
        let descriptor = unsafe { ioctl(vcpu, GET_STATISTICS_FILE) };
        if descriptor < 0 {
            return None;
        }
        // SAFETY: KVM has just created this descriptor for the caller, so nothing else owns it.
        Some(Self(unsafe { File::from_raw_fd(descriptor) }))
    }

    /// Reads the complete file.
    fn content(&self) -> io::Result<Vec<u8>> {
        let mut content = vec![0; 8 << 10];
        let mut length = 0;
        loop {
            let rest = content.get_mut(length..).unwrap_or_default();
            let offset = u64::try_from(length).unwrap_or(u64::MAX);
            match self.0.read_at(rest, offset)? {
                0 if length < content.len() => {
                    content.truncate(length);
                    return Ok(content);
                }
                count => length += count,
            }
            if length == content.len() {
                if length >= MAX_SIZE {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                content.resize(2 * length, 0);
            }
        }
    }
}

impl StatisticsSource for StatisticsFile {
    fn read(&self) -> Result<Vec<Statistic>, HypervisorError> {
        self.content()
            .and_then(|content| parse(&content).ok_or_else(|| io::ErrorKind::InvalidData.into()))
            .map_err(|source| HypervisorError::Refused {
                action: "read the statistics of a vCPU",
                source,
            })
    }
}

/// Parses the content of the file. Values that are not sums, such as a current state, are omitted.
/// Returns `None` if the content is invalid.
fn parse(content: &[u8]) -> Option<Vec<Statistic>> {
    // The first field has flags, which are not used yet, and the fourth the offset of the ID.
    let name_size = size_at(content, 4)?;
    let count = size_at(content, 8)?;
    let descriptions = size_at(content, 16)?;
    let values = content.get(size_at(content, 20)?..)?;
    let size = DESCRIPTION_SIZE.checked_add(name_size)?;
    let descriptions = content
        .get(descriptions..)?
        .get(..count.checked_mul(size)?)?;
    let mut statistics = Vec::with_capacity(count);
    for description in descriptions.chunks_exact(size) {
        let flags = u32::from_le_bytes(*description.first_chunk()?);
        let (exponent, sizes) = description.get(4..)?.split_first_chunk()?;
        let value_count = usize::from(u16::from_le_bytes(*sizes.first_chunk()?));
        let values = values.get(size_at(description, 8)?..)?;
        let values = values.get(..value_count.checked_mul(8)?)?;
        let values = values.as_chunks().0.iter().copied().map(u64::from_le_bytes);
        let is_time =
            flags & UNIT_MASK == UNIT_SECONDS && i16::from_le_bytes(*exponent) == NANOSECONDS;
        let value = match flags & KIND_MASK {
            KIND_CUMULATIVE if is_time => StatisticValue::Time(Duration::from_nanos(values.sum())),
            KIND_CUMULATIVE if flags & UNIT_MASK == UNIT_NONE => {
                StatisticValue::Events(values.sum())
            }
            KIND_LOGARITHMIC_HISTOGRAM if is_time => StatisticValue::Durations(values.collect()),
            _ => continue,
        };
        let name = description.get(DESCRIPTION_SIZE..)?;
        let name = name.split(|byte| *byte == 0).next()?;
        let name = str::from_utf8(name).ok()?;
        let suffix = match value {
            StatisticValue::Events(_) => "",
            StatisticValue::Time(_) => "_ns",
            StatisticValue::Durations(_) => "_hist",
        };
        statistics.push(Statistic {
            name: name.strip_suffix(suffix).unwrap_or(name).to_owned(),
            value,
        });
    }
    Some(statistics)
}

/// Returns the 32-bit number at this offset, which is a size or an offset itself.
fn size_at(content: &[u8], offset: usize) -> Option<usize> {
    let bytes = content.get(offset..)?.first_chunk()?;
    usize::try_from(u32::from_le_bytes(*bytes)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size of the names in the test.
    const NAME_SIZE: usize = 24;

    /// Returns a file with statistics, each with its flags, exponent, name and values.
    fn file(statistics: &[(u32, i16, &str, &[u64])]) -> Vec<u8> {
        let count = u32::try_from(statistics.len()).unwrap();
        let start = 24 + count * u32::try_from(DESCRIPTION_SIZE + NAME_SIZE).unwrap();
        let header = [0, u32::try_from(NAME_SIZE).unwrap(), count, 24, 24, start];
        let mut file: Vec<u8> = header.into_iter().flat_map(u32::to_le_bytes).collect();
        let mut data: Vec<u8> = Vec::new();
        for (flags, exponent, name, values) in statistics {
            file.extend(flags.to_le_bytes());
            file.extend(exponent.to_le_bytes());
            file.extend(u16::try_from(values.len()).unwrap().to_le_bytes());
            file.extend(u32::try_from(data.len()).unwrap().to_le_bytes());
            file.extend(0_u32.to_le_bytes());
            let mut field = name.as_bytes().to_vec();
            field.resize(NAME_SIZE, 0);
            file.extend(field);
            data.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        }
        file.extend(data);
        file
    }

    #[test]
    fn sums_and_histograms_are_read() {
        let file = file(&[
            (0x00, 0, "exits", &[7]),
            (0x01, 0, "guest_mode", &[1]),
            (0x20, -9, "halt_wait_ns", &[1500]),
            (0x24, -9, "halt_wait_hist", &[0, 2, 1]),
        ]);
        let statistic = |name: &str, value| Statistic {
            name: name.to_owned(),
            value,
        };
        let expected = [
            statistic("exits", StatisticValue::Events(7)),
            statistic(
                "halt_wait",
                StatisticValue::Time(Duration::from_nanos(1500)),
            ),
            statistic("halt_wait", StatisticValue::Durations(vec![0, 2, 1])),
        ];
        assert_eq!(parse(&file).unwrap(), expected);
    }

    #[test]
    fn a_truncated_file_is_invalid() {
        let file = file(&[(0x24, -9, "halt_wait_hist", &[0, 2, 1])]);
        assert!((0..file.len()).all(|length| parse(&file[..length]).is_none()));
    }
}
