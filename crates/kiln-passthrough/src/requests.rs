//! The `ioctl` requests of `linux/vfio.h` and `linux/iommufd.h`.

pub(crate) mod device;
pub(crate) mod dma;

use std::io;

use libc::c_int;

/// Returns the size of a structure, which the kernel needs to support later versions of it.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "all structures of this module are smaller than 8 KiB"
)]
pub(crate) const fn size_of_request<T>() -> u32 {
    size_of::<T>() as u32
}

/// Converts the result of a request.
pub(crate) fn check(result: c_int) -> io::Result<c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}
