//! The conversion between the numbers of macOS and those of a guest with Linux on aarch64.

use rustix::fs::{OFlags, RawMode, RenameFlags, Stat, major, minor};
use rustix::io::Errno;

/// The flags of `open` in the guest that the server handles, without the access mode, which has the
/// same number in both systems.
const OPEN_FLAGS: [(u32, OFlags); 6] = [
    (0x80, OFlags::EXCL),
    (0x200, OFlags::TRUNC),
    (0x400, OFlags::APPEND),
    (0x4000, OFlags::DIRECTORY),
    (0x1000, OFlags::DSYNC),
    // This flag includes the previous one.
    (0x10_1000, OFlags::SYNC),
];

/// The first error number that differs between the two systems. All lower ones are equal, except
/// for `EDEADLK`.
const FIRST_DIFFERENT_ERROR: i32 = 35;

/// Returns the flags of `open` in a request.
pub(crate) fn open_flags_from_guest(flags: u32) -> OFlags {
    let access = OFlags::from_bits_retain(flags) & OFlags::ACCMODE;
    let others = OPEN_FLAGS
        .iter()
        .filter(|(number, _)| flags & number == *number);
    others.fold(access, |found, (_, flag)| found | *flag)
}

/// Returns the number of these flags in the guest.
pub(crate) fn open_flags_for_guest(flags: OFlags) -> u32 {
    let access = (flags & OFlags::ACCMODE).bits();
    let others = OPEN_FLAGS.iter().filter(|(_, flag)| flags.contains(*flag));
    others.fold(access, |found, (number, _)| found | number)
}

/// Returns the flags of `renameat2` in a request.
///
/// # Errors
///
/// Fails if this system does not support one of the flags. It has no `RENAME_WHITEOUT`, which
/// leaves the mark of a deleted file for an overlay file system.
pub(crate) fn rename_flags_from_guest(flags: u32) -> Result<RenameFlags, Errno> {
    match flags {
        0 => Ok(RenameFlags::empty()),
        1 => Ok(RenameFlags::NOREPLACE),
        2 => Ok(RenameFlags::EXCHANGE),
        _ => Err(Errno::INVAL),
    }
}

/// Returns the number of an error in the guest. An error without an equivalent is `EIO`.
pub(crate) fn error_for_guest(error: Errno) -> i32 {
    match error {
        Errno::DEADLK => 35,
        error if error.raw_os_error() < FIRST_DIFFERENT_ERROR => error.raw_os_error(),
        Errno::AGAIN => 11,
        // The credentials for a network file system are missing.
        Errno::AUTH | Errno::NEEDAUTH => 13,
        Errno::NAMETOOLONG => 36,
        Errno::NOLCK => 37,
        Errno::NOSYS => 38,
        Errno::NOTEMPTY => 39,
        Errno::LOOP => 40,
        Errno::NOATTR | Errno::NODATA => 61,
        Errno::PROTO => 71,
        Errno::OVERFLOW => 75,
        Errno::ILSEQ => 84,
        Errno::USERS => 87,
        Errno::NOTSUP | Errno::OPNOTSUPP => 95,
        Errno::TIMEDOUT => 110,
        Errno::STALE => 116,
        Errno::DQUOT => 122,
        Errno::CANCELED => 125,
        _ => 5,
    }
}

/// Returns the type and the permissions in a request.
pub(crate) fn mode_from_guest(mode: u32) -> RawMode {
    // The type and the permissions have 16 bits in both systems.
    RawMode::try_from(mode & u32::from(RawMode::MAX)).unwrap_or(0)
}

/// Returns the number of a type and permissions in the guest.
pub(crate) fn mode_for_guest(mode: RawMode) -> u32 {
    mode.into()
}

/// Returns the number of the device that contains a file.
pub(crate) fn device_of(attributes: &Stat) -> u64 {
    attributes.st_dev.cast_unsigned().into()
}

/// Returns the number of hard links of a file.
pub(crate) fn links_of(attributes: &Stat) -> u32 {
    attributes.st_nlink.into()
}

/// Returns the device number of a device node as Linux encodes it in 32 bits.
pub(crate) fn device_for_guest(attributes: &Stat) -> u32 {
    let device = attributes.st_rdev;
    let (major, minor) = (major(device), minor(device));
    (minor & 0xff) | (major << 8) | ((minor & !0xff) << 12)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_of_open_are_converted_in_both_directions() {
        for (number, flags) in [
            (0, OFlags::RDONLY),
            (0x1, OFlags::WRONLY),
            (0x602, OFlags::RDWR | OFlags::TRUNC | OFlags::APPEND),
            (0x1002, OFlags::RDWR | OFlags::DSYNC),
            (0x10_1002, OFlags::RDWR | OFlags::SYNC | OFlags::DSYNC),
            (0x4080, OFlags::DIRECTORY | OFlags::EXCL),
        ] {
            assert_eq!(open_flags_from_guest(number), flags, "{number:#x}");
            assert_eq!(open_flags_for_guest(flags), number, "{flags:?}");
        }
        // The guest handles all others itself, such as `O_DIRECT`.
        assert_eq!(open_flags_from_guest(0x1_0000), OFlags::empty());
    }

    #[test]
    fn errors_have_the_numbers_of_linux() {
        for (error, number) in [
            (Errno::PERM, 1),
            (Errno::NOENT, 2),
            (Errno::AGAIN, 11),
            (Errno::EXIST, 17),
            (Errno::NOSPC, 28),
            (Errno::ROFS, 30),
            (Errno::RANGE, 34),
            (Errno::DEADLK, 35),
            (Errno::NOTEMPTY, 39),
            (Errno::NOATTR, 61),
            (Errno::NOTSUP, 95),
            (Errno::OPNOTSUPP, 95),
            (Errno::STALE, 116),
            // `EBADEXEC`, which Linux does not have.
            (Errno::from_raw_os_error(85), 5),
        ] {
            assert_eq!(error_for_guest(error), number, "{error:?}");
        }
    }

    #[test]
    fn flags_of_rename_without_an_equivalent_are_refused() {
        for flags in [3, 4, 5, u32::MAX] {
            assert_eq!(rename_flags_from_guest(flags), Err(Errno::INVAL));
        }
        assert_eq!(rename_flags_from_guest(2), Ok(RenameFlags::EXCHANGE));
    }
}
