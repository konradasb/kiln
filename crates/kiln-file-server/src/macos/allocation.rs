//! `fallocate` of the guest.
//!
//! macOS can reserve space after the end of a file, and release whole blocks within it. The server
//! executes the operations of Linux with these two:
//!
//! - **An allocation** reserves the space after the end. Holes within the file stay holes, because
//!   only a write could fill them. On APFS, a later write can need new space in any case.
//! - **A hole** releases the whole blocks of its range, and overwrites the rest with zeros.
//!
//! All other operations fail with `EOPNOTSUPP`. Programs then write zeros or copy data themselves,
//! as on many file systems of Linux.

use std::ops::Range;
use std::os::fd::OwnedFd;

use rustix::fs::{fstat, fstatfs, ftruncate};
use rustix::io::{Errno, pwrite};

use super::{revoke_privileges, system_calls};

/// The mode that keeps the size of the file: `FALLOC_FL_KEEP_SIZE`.
const KEEP_SIZE: u32 = 1;

/// The mode that releases a range: `FALLOC_FL_PUNCH_HOLE`, which Linux requires to be combined with
/// [`KEEP_SIZE`].
const HOLE: u32 = 2 | KEEP_SIZE;

/// The unit of `st_blocks` in bytes.
const COUNTED_BLOCK: u64 = 512;

/// The maximum block size of a file system for holes. The server writes less than two blocks of
/// zeros for each hole.
const MAX_BLOCK: u64 = 64 << 10;

/// Executes `fallocate` of the guest. `mode` contains its flags.
///
/// # Errors
///
/// Fails if the drive has not enough space, or if this system does not support the operation.
pub(crate) fn allocate(file: &OwnedFd, mode: u32, offset: u64, size: u64) -> Result<(), Errno> {
    let end = offset.checked_add(size).ok_or(Errno::FBIG)?;
    if size == 0 {
        return Err(Errno::INVAL);
    }
    if i64::try_from(end).is_err() {
        return Err(Errno::FBIG);
    }
    if !matches!(mode, 0 | KEEP_SIZE | HOLE) {
        return Err(Errno::OPNOTSUPP);
    }
    // Linux does this too. This system removes the bits only at a write.
    revoke_privileges(file)?;
    match mode {
        0 => {
            reserve_up_to(file, end)?;
            if end > size_of(file)? {
                ftruncate(file, end)?;
            }
            Ok(())
        }
        KEEP_SIZE => reserve_up_to(file, end),
        HOLE => release(file, offset..end),
        _ => Err(Errno::OPNOTSUPP),
    }
}

/// Reserves the space between the end of a file and this position.
///
/// macOS adds to the space that is reserved already, even after the file was closed. If a file has
/// more blocks than content, the difference is therefore subtracted. A file with holes can have
/// further reserved space, which this does not detect.
fn reserve_up_to(file: &OwnedFd, end: u64) -> Result<(), Errno> {
    let attributes = fstat(file)?;
    let size = attributes.st_size.cast_unsigned();
    let allocated = attributes.st_blocks.cast_unsigned();
    let allocated = allocated.saturating_mul(COUNTED_BLOCK);
    let missing = end.saturating_sub(size.max(allocated));
    if missing == 0 {
        return Ok(());
    }
    let missing = i64::try_from(missing).map_err(|_| Errno::FBIG)?;
    system_calls::reserve_after_end(file, missing).map_err(unsupported)
}

/// Makes a range of a file a hole, as far as it is within the file.
fn release(file: &OwnedFd, range: Range<u64>) -> Result<(), Errno> {
    let size = size_of(file)?;
    let block = u64::from(fstatfs(file)?.f_bsize);
    if !block.is_power_of_two() || block > MAX_BLOCK {
        return Err(Errno::OPNOTSUPP);
    }
    let range = range.start.min(size)..range.end.min(size);
    let first = range
        .start
        .checked_next_multiple_of(block)
        .ok_or(Errno::FBIG)?;
    // Nothing follows the end of the file, so its last block belongs to the hole completely.
    let last = if range.end == size {
        size.checked_next_multiple_of(block).ok_or(Errno::FBIG)?
    } else {
        range.end & !block.saturating_sub(1)
    };
    if first >= last {
        return write_zeros(file, range);
    }
    let signed = |value| i64::try_from(value).map_err(|_| Errno::FBIG);
    let length = signed(last.saturating_sub(first))?;
    system_calls::punch_hole(file, signed(first)?, length).map_err(unsupported)?;
    write_zeros(file, range.start..first.min(range.end))?;
    write_zeros(file, last.min(range.end)..range.end)
}

/// Overwrites a range with zeros, which is shorter than two blocks.
fn write_zeros(file: &OwnedFd, range: Range<u64>) -> Result<(), Errno> {
    let mut start = range.start;
    while start < range.end {
        let zeros = [0; 4096];
        let left = usize::try_from(range.end.saturating_sub(start)).unwrap_or(usize::MAX);
        let part = zeros.get(..left).unwrap_or(&zeros);
        let written = pwrite(file, part, start)?;
        if written == 0 {
            return Err(Errno::IO);
        }
        let written = u64::try_from(written).map_err(|_| Errno::IO)?;
        start = start.saturating_add(written);
    }
    Ok(())
}

/// Returns the size of a file.
fn size_of(file: &OwnedFd) -> Result<u64, Errno> {
    Ok(fstat(file)?.st_size.cast_unsigned())
}

/// Returns the error for a file system that does not support a command of macOS.
fn unsupported(error: Errno) -> Errno {
    match error {
        Errno::NOTSUP | Errno::NOTTY | Errno::INVAL | Errno::NODEV => Errno::OPNOTSUPP,
        error => error,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use kiln_test_files::TestDirectory;

    use super::*;

    /// Returns a file with this content.
    fn file_with(content: &[u8]) -> (TestDirectory, OwnedFd) {
        let directory = TestDirectory::new("allocation");
        let path = directory.join("file");
        fs::write(&path, content).unwrap();
        let file = File::options().read(true).write(true).open(path).unwrap();
        (directory, file.into())
    }

    #[test]
    fn a_hole_contains_zeros_and_nothing_else_changes() {
        const SIZE: usize = 5 * 4096 + 100;
        for range in [
            0..SIZE,
            0..4096,
            100..200,
            100..4096 + 200,
            100..3 * 4096 + 200,
            4096..3 * 4096,
            4 * 4096 + 1..SIZE + 5000,
            5 * 4096 + 50..5 * 4096 + 60,
            SIZE..SIZE + 1,
            SIZE + 10_000..SIZE + 20_000,
        ] {
            let (directory, file) = file_with(&vec![7; SIZE]);
            let offset = u64::try_from(range.start).unwrap();
            let size = u64::try_from(range.len()).unwrap();
            allocate(&file, HOLE, offset, size).unwrap();
            let mut expected = vec![7; SIZE];
            let within = range.start.min(SIZE)..range.end.min(SIZE);
            expected[within].fill(0);
            assert!(
                fs::read(directory.join("file")).unwrap() == expected,
                "{range:?}"
            );
        }
    }

    #[test]
    fn a_hole_releases_space() {
        let (directory, file) = file_with(&vec![7; 1 << 20]);
        rustix::fs::fsync(&file).unwrap();
        let blocks = || fs::metadata(directory.join("file")).unwrap().blocks();
        let before = blocks();
        allocate(&file, HOLE, 10, (1 << 20) - 20).unwrap();
        rustix::fs::fsync(&file).unwrap();
        assert!(blocks() < before / 4, "{} of {before} blocks", blocks());
    }

    #[test]
    fn an_allocation_never_shrinks_a_file() {
        let (directory, file) = file_with(b"content");
        let content = || fs::read(directory.join("file")).unwrap();
        allocate(&file, KEEP_SIZE, 0, 1 << 20).unwrap();
        assert_eq!(content(), b"content");
        allocate(&file, 0, 0, 3).unwrap();
        assert_eq!(content(), b"content");
        allocate(&file, 0, 5, 5).unwrap();
        assert_eq!(content(), b"content\0\0\0");
    }

    #[test]
    fn a_repeated_allocation_reserves_no_further_space() {
        let (directory, file) = file_with(b"content");
        let allocated = || fs::metadata(directory.join("file")).unwrap().blocks() * COUNTED_BLOCK;
        for size in [1 << 20, 1 << 20, 3 << 20, 2 << 20] {
            allocate(&file, KEEP_SIZE, 0, size).unwrap();
        }
        assert!(allocated() >= 3 << 20, "{}", allocated());
        assert!(allocated() < 4 << 20, "{}", allocated());
        allocate(&file, 0, 0, 3 << 20).unwrap();
        assert!(allocated() < 4 << 20, "{}", allocated());
    }

    #[test]
    fn an_allocation_and_a_hole_remove_the_set_user_id_bit() {
        for mode in [0, KEEP_SIZE, HOLE] {
            let (directory, file) = file_with(&[7; 8192]);
            let path = directory.join("file");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o6755)).unwrap();
            allocate(&file, mode, 0, 4096).unwrap();
            let changed = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(changed & 0o7777, 0o755, "{mode}");
        }
    }

    #[test]
    fn invalid_and_unknown_requests_are_refused() {
        let (_directory, file) = file_with(b"content");
        assert_eq!(allocate(&file, 0, 0, 0), Err(Errno::INVAL));
        assert_eq!(allocate(&file, 0, u64::MAX, 2), Err(Errno::FBIG));
        assert_eq!(allocate(&file, 0, 1 << 62, 1 << 62), Err(Errno::FBIG));
        // No drive has this much space.
        allocate(&file, 0, 0, 1 << 60).unwrap_err();
        assert_eq!(size_of(&file), Ok(7));
        for mode in [2, 8, 0x10, 0x11, 0x20, 0x40, u32::MAX] {
            assert_eq!(allocate(&file, mode, 0, 1), Err(Errno::OPNOTSUPP));
        }
    }
}
