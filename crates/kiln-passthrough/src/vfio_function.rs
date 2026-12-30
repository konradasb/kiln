//! A PCI function of the host that VFIO controls.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use kiln_event::Event;
use kiln_memory::DeviceMemory;
use kiln_units::{ByteSize, PciAddress};

use crate::host_function::{HostFunction, InterruptKind, RegisterArea, Registers};
use crate::requests::device::{self, DeviceInfo, RegionAnswer};
use crate::{PAGE_SIZE, PassthroughError};

/// `VFIO_PCI_CONFIG_REGION_INDEX`: the region with the configuration space. The BARs have the
/// indexes 0 to 5.
const CONFIGURATION_REGION: u32 = 7;

/// `VFIO_PCI_INTX_IRQ_INDEX`.
const PIN: u32 = 0;

/// `VFIO_PCI_MSI_IRQ_INDEX`.
const MSI: u32 = 1;

/// `VFIO_PCI_MSIX_IRQ_INDEX`.
const MSIX: u32 = 2;

/// `VFIO_REGION_INFO_FLAG_MMAP`: the region can be mapped.
const CAN_MAP: u32 = 1 << 2;

/// `VFIO_REGION_INFO_CAP_SPARSE_MMAP`: only parts of the region can be mapped.
const SPARSE_CAPABILITY: u16 = 1;

/// A PCI function of the host that VFIO controls. The kernel resets it when it is dropped.
#[derive(Debug)]
pub struct VfioFunction {
    /// The file of the function.
    file: Arc<File>,
    /// Whether the function can be reset.
    has_reset: bool,
    /// The access of other devices to the registers.
    sharing: Sharing,
    /// The regions with the BARs, the expansion ROM and the configuration space, by their indexes.
    regions: Vec<Region>,
}

/// The way in which other devices get access to the registers of a function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sharing {
    /// Through the mapping in this process, which a container accepts.
    Mappings,
    /// Through a DMA buffer, which an iommufd requires.
    Buffers,
}

/// A region of the file: the registers of a BAR, or the configuration space.
#[derive(Clone, Debug, Default)]
struct Region {
    /// The offset in the file.
    offset: u64,
    /// The registers.
    area: RegisterArea,
}

impl From<&RegionAnswer> for Region {
    fn from(answer: &RegionAnswer) -> Self {
        let mappable = if answer.flags & CAN_MAP == 0 {
            Vec::new()
        } else {
            mappable_ranges(answer)
        };
        Self {
            offset: answer.offset,
            area: RegisterArea {
                size: answer.length,
                mappable,
            },
        }
    }
}

impl VfioFunction {
    /// Returns a function whose file has just been opened. The kernel has reset it at that time.
    pub(crate) fn new(
        address: PciAddress,
        file: Arc<File>,
        sharing: Sharing,
    ) -> Result<Self, PassthroughError> {
        let refused = |action| {
            move |source| PassthroughError::Refused {
                address,
                action,
                source,
            }
        };
        let info = device::device_info(&file).map_err(refused("read the properties"))?;
        if info.flags & DeviceInfo::PCI == 0 {
            let reason = "VFIO does not provide it as a PCI device";
            return Err(PassthroughError::Unsupported { address, reason });
        }
        let regions = (0..=CONFIGURATION_REGION).map(|index| {
            // The kernel refuses the expansion ROM of a function that has none.
            let answer = device::region_info(&file, index);
            answer.map_or_else(|_| Region::default(), |answer| Region::from(&answer))
        });
        Ok(Self {
            sharing,
            regions: regions.collect(),
            file,
            has_reset: info.flags & DeviceInfo::RESET != 0,
        })
    }

    /// Returns the region with some registers.
    fn region(&self, registers: Registers) -> io::Result<&Region> {
        let index = match registers {
            Registers::Bar(bar) => bar,
            Registers::Configuration => CONFIGURATION_REGION.try_into().unwrap_or(usize::MAX),
        };
        let region = self.regions.get(index);
        region.ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }

    /// Returns the position of registers in the file.
    fn position(&self, registers: Registers, offset: u64, length: usize) -> io::Result<u64> {
        let region = self.region(registers)?;
        let length = u64::try_from(length).ok();
        let end = length.and_then(|length| offset.checked_add(length));
        if end.is_none_or(|end| end > region.area.size) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(region.offset.saturating_add(offset))
    }
}

impl HostFunction for VfioFunction {
    fn area(&self, registers: Registers) -> io::Result<RegisterArea> {
        Ok(self.region(registers)?.area.clone())
    }

    fn read(&self, registers: Registers, offset: u64, data: &mut [u8]) -> io::Result<()> {
        let position = self.position(registers, offset, data.len())?;
        self.file.read_exact_at(data, position)
    }

    fn write(&self, registers: Registers, offset: u64, data: &[u8]) -> io::Result<()> {
        let position = self.position(registers, offset, data.len())?;
        self.file.write_all_at(data, position)
    }

    fn map(&self, bar: usize, range: &Range<u64>) -> io::Result<DeviceMemory> {
        let region = self.region(Registers::Bar(bar))?;
        let offset = region.offset.saturating_add(range.start);
        let size = ByteSize::from_bytes(range.end.saturating_sub(range.start));
        let memory = DeviceMemory::map(self.file.as_fd(), offset, size)?;
        if self.sharing == Sharing::Mappings {
            return Ok(memory);
        }
        let index = u32::try_from(bar).unwrap_or(u32::MAX);
        Ok(match device::dma_buffer(&self.file, index, range) {
            Ok(buffer) => memory.with_buffer(buffer),
            Err(error) => {
                log::debug!("BAR {bar} of a device has no DMA buffer: {error}");
                memory
            }
        })
    }

    fn set_interrupts(&self, kind: InterruptKind, events: &[Arc<Event>]) -> io::Result<()> {
        let kind = match kind {
            InterruptKind::Pin => PIN,
            InterruptKind::Msi => MSI,
            InterruptKind::Msix => MSIX,
        };
        device::set_interrupts(&self.file, kind, events)
    }

    fn unmask_pin(&self) -> io::Result<()> {
        device::unmask(&self.file, PIN)
    }

    fn reset(&self) -> io::Result<()> {
        if self.has_reset {
            device::reset(&self.file)?;
        }
        Ok(())
    }
}

/// Returns the mappable ranges of a mappable region. A capability restricts them if the region
/// contains registers that need the control of the kernel.
fn mappable_ranges(region: &RegionAnswer) -> Vec<Range<u64>> {
    let whole = 0..region.length & !(PAGE_SIZE - 1);
    let mut offset = usize::try_from(region.capabilities).unwrap_or(0);
    // Each capability starts with its ID, a version, and the offset of the next one.
    for _ in 0..region.bytes.len() / 8 {
        let Some(header) = bytes_at(&region.bytes, offset).filter(|_| offset != 0) else {
            break;
        };
        let [id0, id1, _, _, next @ ..]: [u8; 8] = header;
        if u16::from_le_bytes([id0, id1]) == SPARSE_CAPABILITY {
            return sparse_ranges(&region.bytes, offset, whole.end);
        }
        offset = usize::try_from(u32::from_le_bytes(next)).unwrap_or(0);
    }
    if whole.is_empty() {
        Vec::new()
    } else {
        vec![whole]
    }
}

/// Returns the ranges in a capability that lists them.
fn sparse_ranges(bytes: &[u8], capability: usize, end: u64) -> Vec<Range<u64>> {
    let count = bytes_at(bytes, capability.saturating_add(8)).map_or(0, u32::from_le_bytes);
    let first = capability.saturating_add(16);
    let areas = (first..bytes.len()).step_by(16);
    let mut ranges: Vec<_> = areas
        .take(usize::try_from(count).unwrap_or(0))
        .filter_map(|area| {
            let start = u64::from_le_bytes(bytes_at(bytes, area)?);
            let size = u64::from_le_bytes(bytes_at(bytes, area.checked_add(8)?)?);
            // Only whole pages can be mapped.
            let end = start.checked_add(size)?.min(end) & !(PAGE_SIZE - 1);
            let start = start.checked_next_multiple_of(PAGE_SIZE)?;
            (start < end).then_some(start..end)
        })
        .collect();
    ranges.sort_by_key(|range| range.start);
    ranges
}

/// Returns the bytes at an offset.
fn bytes_at<const COUNT: usize>(bytes: &[u8], offset: usize) -> Option<[u8; COUNT]> {
    bytes.get(offset..)?.first_chunk().copied()
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    /// Returns a region of 64 KiB with these capabilities after the structure.
    fn region(capabilities: &[u8]) -> RegionAnswer {
        let mut bytes = vec![0; 32];
        bytes.extend(capabilities);
        RegionAnswer {
            flags: CAN_MAP,
            length: 0x1_0000,
            offset: 0,
            capabilities: if capabilities.is_empty() { 0 } else { 32 },
            bytes,
        }
    }

    #[test]
    fn a_capability_restricts_the_mappable_ranges() {
        let ranges = |capabilities: &[u8]| -> Vec<_> {
            let ranges = mappable_ranges(&region(capabilities)).into_iter();
            ranges.map(|range| (range.start, range.end)).collect()
        };
        assert_eq!(ranges(&[]), [(0, 0x1_0000)]);
        // `VFIO_REGION_INFO_CAP_MSIX_MAPPABLE` has no content.
        let mut capabilities = vec![3, 0, 1, 0, 40, 0, 0, 0];
        capabilities.extend([1, 0, 1, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
        for value in [0x8000_u64, 0x2000, 0x0, 0x1800] {
            capabilities.extend(value.to_le_bytes());
        }
        assert_eq!(ranges(&capabilities), [(0, 0x1000), (0x8000, 0xa000)]);
        // An area of 8 KiB that starts in the middle of a page contains only one whole page.
        let mut unaligned = vec![1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        for value in [0x800_u64, 0x2000] {
            unaligned.extend(value.to_le_bytes());
        }
        assert_eq!(ranges(&unaligned), [(0x1000, 0x2000)]);
        // A loop in the list ends.
        assert_eq!(ranges(&[3, 0, 1, 0, 32, 0, 0, 0]), [(0, 0x1_0000)]);
    }
}
