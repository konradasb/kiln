//! The requests for one device: its registers, interrupts and reset.
#![expect(unsafe_code, reason = "the requests have no safe interface")]

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;

use kiln_event::Event;
use kiln_ioctl::{ioctl, ioctl_with_mut_ptr, ioctl_with_mut_ref, ioctl_with_ptr, ioctl_with_ref};
use libc::c_ulong;
use zerocopy::{FromBytes, IntoBytes};

use super::size_of_request;

/// `VFIO_DEVICE_GET_INFO`: reads the properties of a device.
const DEVICE_GET_INFO: c_ulong = 0x3b6b;

/// `VFIO_DEVICE_GET_REGION_INFO`: reads the properties of a region.
const DEVICE_GET_REGION_INFO: c_ulong = 0x3b6c;

/// `VFIO_DEVICE_SET_IRQS`: connects interrupts with events, or disables them.
const DEVICE_SET_IRQS: c_ulong = 0x3b6e;

/// `VFIO_DEVICE_RESET`: resets a device.
const DEVICE_RESET: c_ulong = 0x3b6f;

/// `VFIO_DEVICE_FEATURE`: uses an optional function of a device.
const DEVICE_FEATURE: c_ulong = 0x3b75;

/// `VFIO_DEVICE_FEATURE_GET` and `VFIO_DEVICE_FEATURE_DMA_BUF`, which Linux 6.19 added.
const GET_DMA_BUFFER: u32 = 1 << 16 | 0xb;

/// `VFIO_IRQ_SET_DATA_NONE` and `VFIO_IRQ_SET_ACTION_TRIGGER`.
const DISABLE_INTERRUPTS: u32 = 1 << 0 | 1 << 5;

/// `VFIO_IRQ_SET_DATA_EVENTFD` and `VFIO_IRQ_SET_ACTION_TRIGGER`.
const TRIGGER_EVENTS: u32 = 1 << 2 | 1 << 5;

/// `VFIO_IRQ_SET_DATA_NONE` and `VFIO_IRQ_SET_ACTION_UNMASK`.
const UNMASK_INTERRUPT: u32 = 1 << 0 | 1 << 4;

/// The space for the capabilities of a region, in units of 8 bytes. A list of 250 areas fits.
const REGION_WORDS: usize = 512;

/// `struct vfio_device_info`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(crate) struct DeviceInfo {
    /// The size of this structure.
    size: u32,
    /// The properties.
    pub(crate) flags: u32,
    /// The number of regions.
    pub(crate) region_count: u32,
    /// The number of interrupt types.
    pub(crate) interrupt_types: u32,
    /// The offset of the first capability.
    capabilities: u32,
    /// Unused.
    reserved: u32,
}

impl DeviceInfo {
    /// `VFIO_DEVICE_FLAGS_RESET`: the device can be reset.
    pub(crate) const RESET: u32 = 1 << 0;

    /// `VFIO_DEVICE_FLAGS_PCI`: the device is a PCI device.
    pub(crate) const PCI: u32 = 1 << 1;
}

/// `struct vfio_region_info`, without its capabilities.
#[derive(Clone, Copy, Debug, Default, FromBytes, IntoBytes, zerocopy::Immutable)]
#[repr(C)]
struct RawRegion {
    /// The size of this structure with the capabilities.
    size: u32,
    /// The properties.
    flags: u32,
    /// The index of the region.
    index: u32,
    /// The offset of the first capability.
    capabilities: u32,
    /// The size of the region.
    length: u64,
    /// The offset of the region in the file of the device.
    offset: u64,
}

/// The answer to [`region_info`].
#[derive(Clone, Debug)]
pub(crate) struct RegionAnswer {
    /// The properties.
    pub(crate) flags: u32,
    /// The size of the region.
    pub(crate) length: u64,
    /// The offset of the region in the file of the device.
    pub(crate) offset: u64,
    /// The whole answer, which contains the capabilities.
    pub(crate) bytes: Vec<u8>,
    /// The offset of the first capability in `bytes`, or 0.
    pub(crate) capabilities: u32,
}

/// `struct vfio_device_feature` with `struct vfio_device_feature_dma_buf` and one range.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct DmaBufferRequest {
    /// The size of this structure.
    size: u32,
    /// The operation and the feature.
    flags: u32,
    /// The index of the region.
    region: u32,
    /// The flags of the new file descriptor.
    open_flags: i32,
    /// Unused.
    buffer_flags: u32,
    /// The number of ranges.
    range_count: u32,
    /// The offset of the range in the region.
    offset: u64,
    /// The size of the range.
    length: u64,
}

/// Returns the properties of a device.
pub(crate) fn device_info(device: &File) -> io::Result<DeviceInfo> {
    let mut info = DeviceInfo {
        // Without the capabilities, which Linux 6.4 added.
        size: 16,
        ..DeviceInfo::default()
    };
    // SAFETY: the kernel writes at most one structure of this type.
    unsafe { ioctl_with_mut_ref(device, DEVICE_GET_INFO, &mut info) }?;
    Ok(info)
}

/// Returns the properties of a region.
pub(crate) fn region_info(device: &File, index: u32) -> io::Result<RegionAnswer> {
    let mut words = vec![0_u64; REGION_WORDS];
    let bytes = words.as_mut_bytes();
    let request = RawRegion {
        size: u32::try_from(bytes.len()).unwrap_or(0),
        index,
        ..RawRegion::default()
    };
    let (header, _) = bytes.split_at_mut(size_of::<RawRegion>());
    header.copy_from_slice(request.as_bytes());
    let start = words.as_mut_ptr();
    // SAFETY: the kernel reads and writes at most as many bytes as the size in the request, which
    // is that of the buffer. The buffer has the alignment of the structure.
    unsafe { ioctl_with_mut_ptr(device, DEVICE_GET_REGION_INFO, start) }?;
    let bytes = words.as_bytes().to_vec();
    let (raw, _) = RawRegion::read_from_prefix(&bytes)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    // If the capabilities need more space, the kernel returns only their size, and no offset.
    Ok(RegionAnswer {
        flags: raw.flags,
        length: raw.length,
        offset: raw.offset,
        capabilities: raw.capabilities,
        bytes,
    })
}

/// Returns a DMA buffer with registers of a region, through which other devices can access them.
///
/// # Errors
///
/// Fails before Linux 6.19, and for a device that supports no access by others.
pub(crate) fn dma_buffer(device: &File, region: u32, range: &Range<u64>) -> io::Result<OwnedFd> {
    let request = DmaBufferRequest {
        size: size_of_request::<DmaBufferRequest>(),
        flags: GET_DMA_BUFFER,
        region,
        open_flags: libc::O_RDWR | libc::O_CLOEXEC,
        buffer_flags: 0,
        range_count: 1,
        offset: range.start,
        length: range.end.saturating_sub(range.start),
    };
    // SAFETY: the kernel reads one structure of this type.
    let buffer = unsafe { ioctl_with_ref(device, DEVICE_FEATURE, &request) }?;
    // SAFETY: the kernel has just opened this descriptor for the caller.
    Ok(unsafe { OwnedFd::from_raw_fd(buffer) })
}

/// Lets the device signal an event for each of the first interrupts of a type. Without events, the
/// interrupts of the type are disabled.
///
/// # Errors
///
/// Fails if the kernel refuses the request, or if the host has too few interrupts.
pub(crate) fn set_interrupts(device: &File, kind: u32, events: &[Arc<Event>]) -> io::Result<()> {
    // `struct vfio_irq_set`: its size, the flags, the type, the first interrupt, their number, and
    // the events. All fields have 32 bits.
    let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
    let size = count.saturating_mul(4).saturating_add(20);
    let flags = if events.is_empty() {
        DISABLE_INTERRUPTS
    } else {
        TRIGGER_EVENTS
    };
    let mut request = vec![size, flags, kind, 0, count];
    let descriptors = events.iter().map(AsRawFd::as_raw_fd);
    request.extend(descriptors.map(i32::cast_unsigned));
    // SAFETY: the kernel reads as many bytes as the size in the request, which is that of the
    // vector.
    let available = unsafe { ioctl_with_ptr(device, DEVICE_SET_IRQS, request.as_ptr()) }?;
    check_available(available, count)
}

/// Checks the result of a request for interrupts. If the host has too few, the kernel enables none,
/// and returns the available number instead of an error.
fn check_available(available: i32, needed: u32) -> io::Result<()> {
    if available == 0 {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "the device needs {needed} interrupts, but the host has only {available}"
    )))
}

/// Allows the first interrupt of a type to signal its event again.
pub(crate) fn unmask(device: &File, kind: u32) -> io::Result<()> {
    let request: [u32; 5] = [20, UNMASK_INTERRUPT, kind, 0, 1];
    // SAFETY: the kernel reads as many bytes as the size in the request, which is that of the
    // array.
    unsafe { ioctl_with_ptr(device, DEVICE_SET_IRQS, request.as_ptr()) }?;
    Ok(())
}

/// Resets a device.
pub(crate) fn reset(device: &File) -> io::Result<()> {
    // SAFETY: the request has no argument.
    unsafe { ioctl(device, DEVICE_RESET) }?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_few_interrupts_are_an_error() {
        check_available(0, 8).unwrap();
        let error = check_available(3, 8).unwrap_err().to_string();
        assert!(
            error.contains("8 interrupts") && error.contains("only 3"),
            "{error}"
        );
    }
}
