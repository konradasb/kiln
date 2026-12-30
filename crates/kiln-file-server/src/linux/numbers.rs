//! Numbers of the kernel interface, which the host and the guest share.

use rustix::fs::{OFlags, RawMode, RenameFlags, Stat, major, minor};
use rustix::io::Errno;

/// Returns the flags of `open` in a request.
pub(crate) const fn open_flags_from_guest(flags: u32) -> OFlags {
    OFlags::from_bits_retain(flags)
}

/// Returns the number of these flags in the guest.
pub(crate) const fn open_flags_for_guest(flags: OFlags) -> u32 {
    flags.bits()
}

/// Returns the flags of `renameat2` in a request.
///
/// # Errors
///
/// Fails if the server does not support one of the flags.
pub(crate) fn rename_flags_from_guest(flags: u32) -> Result<RenameFlags, Errno> {
    let flags = RenameFlags::from_bits_retain(flags);
    let supported = RenameFlags::NOREPLACE | RenameFlags::EXCHANGE | RenameFlags::WHITEOUT;
    if !supported.contains(flags) {
        return Err(Errno::INVAL);
    }
    Ok(flags)
}

/// Returns the number of an error in the guest.
pub(crate) const fn error_for_guest(error: Errno) -> i32 {
    error.raw_os_error()
}

/// Returns the type and the permissions in a request.
pub(crate) const fn mode_from_guest(mode: u32) -> RawMode {
    mode
}

/// Returns the number of a type and permissions in the guest.
pub(crate) const fn mode_for_guest(mode: RawMode) -> u32 {
    mode
}

/// Returns the number of the device that contains a file.
pub(crate) const fn device_of(attributes: &Stat) -> u64 {
    attributes.st_dev
}

/// Returns the number of hard links of a file.
#[cfg_attr(
    target_arch = "aarch64",
    expect(
        clippy::useless_conversion,
        reason = "the number has 64 bits on x86-64"
    )
)]
pub(crate) fn links_of(attributes: &Stat) -> u32 {
    u32::try_from(attributes.st_nlink).unwrap_or(u32::MAX)
}

/// Returns the device number of a device node as the kernel encodes it in 32 bits.
pub(crate) fn device_for_guest(attributes: &Stat) -> u32 {
    let device = attributes.st_rdev;
    let (major, minor) = (major(device), minor(device));
    (minor & 0xff) | (major << 8) | ((minor & !0xff) << 12)
}
