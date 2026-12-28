//! The requests for the memory that devices can access: groups and containers, and the address
//! spaces of an iommufd.
#![expect(unsafe_code, reason = "the requests have no safe interface")]

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, RawFd};

use kiln_memory::{DeviceMemory, HostRange};
use kiln_units::GuestAddress;
use libc::c_ulong;
use vmm_sys_util::ioctl::{
    ioctl, ioctl_with_mut_ref, ioctl_with_ptr, ioctl_with_ref, ioctl_with_val,
};

use super::{check, size_of_request};

/// `VFIO_GET_API_VERSION`: reads the version of the interface, which has always been 0.
const GET_API_VERSION: c_ulong = 0x3b64;

/// `VFIO_CHECK_EXTENSION`: checks whether a container supports a type of IOMMU.
const CHECK_EXTENSION: c_ulong = 0x3b65;

/// `VFIO_SET_IOMMU`: selects the type of IOMMU of a container.
const SET_IOMMU: c_ulong = 0x3b66;

/// `VFIO_GROUP_GET_STATUS`: reads whether all devices of a group are available.
const GROUP_GET_STATUS: c_ulong = 0x3b67;

/// `VFIO_GROUP_SET_CONTAINER`: adds a group to a container.
const GROUP_SET_CONTAINER: c_ulong = 0x3b68;

/// `VFIO_GROUP_UNSET_CONTAINER`: removes a group from its container.
const GROUP_UNSET_CONTAINER: c_ulong = 0x3b69;

/// `VFIO_GROUP_GET_DEVICE_FD`: opens a device of a group.
const GROUP_GET_DEVICE_FD: c_ulong = 0x3b6a;

/// `VFIO_IOMMU_MAP_DMA`: makes memory accessible to the devices of a container.
const IOMMU_MAP_DMA: c_ulong = 0x3b71;

/// `VFIO_IOMMU_UNMAP_DMA`: ends the access to memory.
const IOMMU_UNMAP_DMA: c_ulong = 0x3b72;

/// `VFIO_DEVICE_BIND_IOMMUFD`: connects a device with an iommufd.
const DEVICE_BIND_IOMMUFD: c_ulong = 0x3b76;

/// `VFIO_DEVICE_ATTACH_IOMMUFD_PT`: selects the address space of a device.
const DEVICE_ATTACH_IOMMUFD_PT: c_ulong = 0x3b77;

/// `IOMMU_IOAS_ALLOC`: creates an address space.
const IOAS_ALLOC: c_ulong = 0x3b81;

/// `IOMMU_IOAS_MAP`: makes memory accessible in an address space.
const IOAS_MAP: c_ulong = 0x3b85;

/// `IOMMU_IOAS_UNMAP`: ends the access to memory.
const IOAS_UNMAP: c_ulong = 0x3b86;

/// `IOMMU_IOAS_MAP_FILE`: makes the content of a file accessible in an address space.
const IOAS_MAP_FILE: c_ulong = 0x3b8f;

/// `VFIO_TYPE1v2_IOMMU`: the IOMMU of x86-64 and aarch64 servers.
const TYPE1_V2: c_ulong = 3;

/// `VFIO_GROUP_FLAGS_VIABLE`: all devices of the group are available.
const GROUP_VIABLE: u32 = 1 << 0;

/// `VFIO_DMA_MAP_FLAG_READ` and `VFIO_DMA_MAP_FLAG_WRITE`.
const DMA_READ_WRITE: u32 = 0b11;

/// `IOMMU_IOAS_MAP_FIXED_IOVA`, `IOMMU_IOAS_MAP_WRITEABLE` and `IOMMU_IOAS_MAP_READABLE`.
const IOAS_FIXED_READ_WRITE: u32 = 0b111;

/// `struct vfio_group_status`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct GroupStatus {
    /// The size of this structure.
    size: u32,
    /// The properties.
    flags: u32,
}

/// `struct vfio_iommu_type1_dma_map`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct MapRequest {
    /// The size of this structure.
    size: u32,
    /// The access.
    flags: u32,
    /// The address in this process.
    host_address: u64,
    /// The address for the devices.
    device_address: u64,
    /// The size of the memory.
    length: u64,
}

/// `struct vfio_iommu_type1_dma_unmap`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct UnmapRequest {
    /// The size of this structure.
    size: u32,
    /// Unused.
    flags: u32,
    /// The address for the devices.
    device_address: u64,
    /// The size of the memory.
    length: u64,
}

/// `struct vfio_device_bind_iommufd`, without the fields of Linux 6.18.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct BindRequest {
    /// The size of this structure.
    size: u32,
    /// Unused.
    flags: u32,
    /// The file descriptor of the iommufd.
    iommufd: RawFd,
    /// The kernel writes the ID of the device here.
    device: u32,
}

/// `struct vfio_device_attach_iommufd_pt`, without the fields of Linux 6.15.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct AttachRequest {
    /// The size of this structure.
    size: u32,
    /// Unused.
    flags: u32,
    /// The ID of the address space.
    space: u32,
}

/// `struct iommu_ioas_alloc`.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct AllocateRequest {
    /// The size of this structure.
    size: u32,
    /// Unused.
    flags: u32,
    /// The kernel writes the ID of the address space here.
    space: u32,
}

/// `struct iommu_ioas_map`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct SpaceMapRequest {
    /// The size of this structure.
    size: u32,
    /// The access, and that the address is fixed.
    flags: u32,
    /// The ID of the address space.
    space: u32,
    /// Unused.
    reserved: u32,
    /// The address in this process.
    host_address: u64,
    /// The size of the memory.
    length: u64,
    /// The address for the devices.
    device_address: u64,
}

/// `struct iommu_ioas_map_file`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct SpaceMapFileRequest {
    /// The size of this structure.
    size: u32,
    /// The access, and that the address is fixed.
    flags: u32,
    /// The ID of the address space.
    space: u32,
    /// The file descriptor.
    file: RawFd,
    /// The offset in the file.
    offset: u64,
    /// The size of the range.
    length: u64,
    /// The address for the devices.
    device_address: u64,
}

/// `struct iommu_ioas_unmap`.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct SpaceUnmapRequest {
    /// The size of this structure.
    size: u32,
    /// The ID of the address space.
    space: u32,
    /// The address for the devices.
    device_address: u64,
    /// The size of the memory. The kernel replaces it by the size that was unmapped.
    length: u64,
}

/// Returns the address of memory for the kernel.
fn address_of(memory: &HostRange<'_>) -> u64 {
    // The conversion cannot fail, because an address has at most 64 bits.
    u64::try_from(memory.as_ptr().expose_provenance()).unwrap_or(0)
}

/// Selects the IOMMU of a container. The container must contain a group.
pub(crate) fn select_iommu(container: &File) -> io::Result<()> {
    // SAFETY: the request has no argument.
    let version = check(unsafe { ioctl(container, GET_API_VERSION) })?;
    // SAFETY: the argument is a number.
    let is_supported = check(unsafe { ioctl_with_val(container, CHECK_EXTENSION, TYPE1_V2) })?;
    if version != 0 || is_supported == 0 {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // SAFETY: the argument is a number.
    check(unsafe { ioctl_with_val(container, SET_IOMMU, TYPE1_V2) })?;
    Ok(())
}

/// Returns whether all devices of a group are available to VFIO.
pub(crate) fn is_group_viable(group: &File) -> io::Result<bool> {
    let mut status = GroupStatus {
        size: size_of_request::<GroupStatus>(),
        flags: 0,
    };
    // SAFETY: the kernel writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(group, GROUP_GET_STATUS, &mut status) })?;
    Ok(status.flags & GROUP_VIABLE != 0)
}

/// Adds a group to a container.
pub(crate) fn add_group(group: &File, container: &File) -> io::Result<()> {
    let container = container.as_raw_fd();
    // SAFETY: the kernel reads one integer.
    check(unsafe { ioctl_with_ref(group, GROUP_SET_CONTAINER, &container) })?;
    Ok(())
}

/// Removes a group without open devices from its container. The container loses its IOMMU and all
/// mappings with the last group.
pub(crate) fn remove_group(group: &File) -> io::Result<()> {
    // SAFETY: the request has no argument.
    check(unsafe { ioctl(group, GROUP_UNSET_CONTAINER) })?;
    Ok(())
}

/// Opens the device with this name in a group. The container of the group must have an IOMMU.
pub(crate) fn open_device(group: &File, name: &str) -> io::Result<File> {
    let name = CString::new(name)?;
    // SAFETY: the kernel reads a string that ends with a zero.
    let device = check(unsafe { ioctl_with_ptr(group, GROUP_GET_DEVICE_FD, name.as_ptr()) })?;
    // SAFETY: the kernel has just opened this descriptor for the caller.
    Ok(unsafe { File::from_raw_fd(device) })
}

/// Makes memory accessible to the devices of a container at a guest address.
pub(crate) fn map(container: &File, start: GuestAddress, memory: &HostRange<'_>) -> io::Result<()> {
    let request = MapRequest {
        size: size_of_request::<MapRequest>(),
        flags: DMA_READ_WRITE,
        host_address: address_of(memory),
        device_address: start.as_u64(),
        length: memory.size().as_u64(),
    };
    // SAFETY: the kernel reads one structure of this type. The devices write to guest memory, to
    // which no references exist, and the kernel keeps its pages until they are unmapped.
    check(unsafe { ioctl_with_ref(container, IOMMU_MAP_DMA, &request) })?;
    Ok(())
}

/// Makes registers accessible to the devices of a container at a guest address.
pub(crate) fn map_registers(
    container: &File,
    start: GuestAddress,
    registers: &DeviceMemory,
) -> io::Result<()> {
    let request = MapRequest {
        size: size_of_request::<MapRequest>(),
        flags: DMA_READ_WRITE,
        // The conversion cannot fail, because an address has at most 64 bits.
        host_address: u64::try_from(registers.as_ptr().expose_provenance()).unwrap_or(0),
        device_address: start.as_u64(),
        length: registers.size().as_u64(),
    };
    // SAFETY: the kernel reads one structure of this type. It reads the physical addresses from the
    // mapping, and does not refer to the mapping afterwards. Kiln never accesses the registers
    // through this mapping.
    check(unsafe { ioctl_with_ref(container, IOMMU_MAP_DMA, &request) })?;
    Ok(())
}

/// Ends the access of the devices of a container to memory or registers.
pub(crate) fn unmap(container: &File, start: GuestAddress, length: u64) -> io::Result<()> {
    let mut request = UnmapRequest {
        size: size_of_request::<UnmapRequest>(),
        flags: 0,
        device_address: start.as_u64(),
        length,
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(container, IOMMU_UNMAP_DMA, &mut request) })?;
    Ok(())
}

/// Connects a device with an iommufd.
pub(crate) fn bind(device: &File, iommufd: &File) -> io::Result<()> {
    let mut request = BindRequest {
        size: size_of_request::<BindRequest>(),
        flags: 0,
        iommufd: iommufd.as_raw_fd(),
        device: 0,
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(device, DEVICE_BIND_IOMMUFD, &mut request) })?;
    Ok(())
}

/// Creates an address space, and returns its ID.
pub(crate) fn allocate_space(iommufd: &File) -> io::Result<u32> {
    let mut request = AllocateRequest {
        size: size_of_request::<AllocateRequest>(),
        ..AllocateRequest::default()
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(iommufd, IOAS_ALLOC, &mut request) })?;
    Ok(request.space)
}

/// Moves a device into an address space.
pub(crate) fn enter_space(device: &File, space: u32) -> io::Result<()> {
    let mut request = AttachRequest {
        size: size_of_request::<AttachRequest>(),
        flags: 0,
        space,
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(device, DEVICE_ATTACH_IOMMUFD_PT, &mut request) })?;
    Ok(())
}

/// Makes memory accessible in an address space at a guest address.
pub(crate) fn map_in_space(
    iommufd: &File,
    space: u32,
    start: GuestAddress,
    memory: &HostRange<'_>,
) -> io::Result<()> {
    let mut request = SpaceMapRequest {
        size: size_of_request::<SpaceMapRequest>(),
        flags: IOAS_FIXED_READ_WRITE,
        space,
        reserved: 0,
        host_address: address_of(memory),
        length: memory.size().as_u64(),
        device_address: start.as_u64(),
    };
    // SAFETY: the kernel reads and writes one structure of this type. For the memory, the same
    // applies as in `map`.
    check(unsafe { ioctl_with_mut_ref(iommufd, IOAS_MAP, &mut request) })?;
    Ok(())
}

/// Makes a DMA buffer accessible in an address space at a guest address.
pub(crate) fn map_buffer_in_space(
    iommufd: &File,
    space: u32,
    start: GuestAddress,
    buffer: BorrowedFd<'_>,
    length: u64,
) -> io::Result<()> {
    let mut request = SpaceMapFileRequest {
        size: size_of_request::<SpaceMapFileRequest>(),
        flags: IOAS_FIXED_READ_WRITE,
        space,
        file: buffer.as_raw_fd(),
        offset: 0,
        length,
        device_address: start.as_u64(),
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(iommufd, IOAS_MAP_FILE, &mut request) })?;
    Ok(())
}

/// Ends the access to memory in an address space.
pub(crate) fn unmap_in_space(
    iommufd: &File,
    space: u32,
    start: GuestAddress,
    length: u64,
) -> io::Result<()> {
    let mut request = SpaceUnmapRequest {
        size: size_of_request::<SpaceUnmapRequest>(),
        space,
        device_address: start.as_u64(),
        length,
    };
    // SAFETY: the kernel reads and writes one structure of this type.
    check(unsafe { ioctl_with_mut_ref(iommufd, IOAS_UNMAP, &mut request) })?;
    Ok(())
}
