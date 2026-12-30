//! The `ioctl` requests of `linux/vfio.h` and `linux/iommufd.h`.

pub(crate) mod device;
pub(crate) mod dma;

/// Returns the size of a structure, which the kernel needs to support later versions of it.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "all structures of this module are smaller than 8 KiB"
)]
pub(crate) const fn size_of_request<T>() -> u32 {
    size_of::<T>() as u32
}
