//! Fewer disk requests for a file with many small parts.
//!
//! An incremental snapshot of an idle guest consists of up to about 500 runs of changed pages. In a
//! large file, ext4 keeps the distances between the runs on the disk too, so each run is a separate
//! disk request. Cloud volumes limit the number of requests more than their size. A small gap is
//! therefore filled with zeros, which joins the two runs into one request.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;

/// The size of the largest gap to fill: three pages. A larger limit joins only a few more runs,
/// but adds more zeros to the file.
const LARGEST_GAP: usize = 12 << 10;

/// Writes zeros to the small gaps between these parts of an empty file. The parts must be in
/// ascending order. They are not written themselves.
///
/// A reader of the file must know the positions of the parts, because the data in a gap has no
/// meaning.
///
/// # Errors
///
/// Fails if the file cannot be written.
pub fn fill_small_gaps(file: &File, parts: &[Range<u64>]) -> io::Result<()> {
    let zeros = vec![0; LARGEST_GAP];
    for (before, after) in parts.iter().zip(parts.iter().skip(1)) {
        let length = after.start.saturating_sub(before.end);
        let content = usize::try_from(length)
            .ok()
            .and_then(|length| zeros.get(..length));
        if let Some(content) = content {
            file.write_all_at(content, before.end)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;

    #[test]
    fn only_small_gaps_are_filled() {
        const PAGE: u64 = 4096;
        let file = File::from(memfd_create("parts", MemfdFlags::CLOEXEC).unwrap());
        let pages = |pages: Range<u64>| pages.start * PAGE..pages.end * PAGE;
        // The gaps have 0, 1, 3 and 4 pages.
        let parts = [2..3, 3..4, 5..6, 9..10, 14..16].map(pages);
        fill_small_gaps(&file, &parts).unwrap();
        let metadata = file.metadata().unwrap();
        assert_eq!((metadata.len(), metadata.blocks()), (9 * PAGE, 4 * 8));
        fill_small_gaps(&file, &[]).unwrap();
    }
}
