//! Copies ranges between files, in the kernel if possible.
//!
//! All calls contain explicit positions. A file position belongs to the open file description,
//! which forked processes share, so they would move it for each other.

use std::fs::File;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_direct_io::AlignedBuffer;
use rustix::io::Errno;

use crate::system::copy_file_range;

/// The maximum size of one `copy_file_range` call. A copy can only be interrupted between calls, so
/// this value limits the delay.
const STEP: usize = 16 << 20;

/// The size of the buffer for a copy in user space.
const BUFFER_SIZE: usize = 1 << 20;

/// Copies the range `source` of a file to the position `target` of another file.
///
/// # Errors
///
/// Fails if a file cannot be read or written, or if the source ends within the range.
pub(crate) fn copy_range(
    from: &File,
    to: &File,
    mut source: Range<u64>,
    mut target: u64,
) -> io::Result<()> {
    while source.start < source.end {
        let left = source.end.saturating_sub(source.start);
        let size = usize::try_from(left).unwrap_or(STEP).min(STEP);
        // After a success, the kernel has advanced both positions.
        match copy_file_range(from, Some(&mut source.start), to, Some(&mut target), size) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) | Err(Errno::INTR) => {}
            // The file systems do not support a copy in the kernel.
            Err(Errno::XDEV | Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS) => {
                return copy_through_memory(from, to, source, target);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Copies the range with a buffer in user space. The source can be open for direct I/O.
fn copy_through_memory(
    from: &File,
    to: &File,
    mut source: Range<u64>,
    mut target: u64,
) -> io::Result<()> {
    let mut buffer = AlignedBuffer::with_room_for(BUFFER_SIZE);
    while source.start < source.end {
        let left = source.end.saturating_sub(source.start);
        let size = usize::try_from(left).unwrap_or(BUFFER_SIZE);
        let part = buffer.read(from, source.start, size.min(BUFFER_SIZE))?;
        to.write_all_at(part, target)?;
        source.start = advance(source.start, part.len());
        target = advance(target, part.len());
    }
    Ok(())
}

/// Returns `position` advanced by `count` bytes.
fn advance(position: u64, count: usize) -> u64 {
    // No file has this size.
    position.saturating_add(u64::try_from(count).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn both_ways_copy_the_same() {
        let content: Vec<u8> = (0..=u8::MAX).cycle().take(3 * BUFFER_SIZE / 2).collect();
        let mut from = tempfile();
        from.write_all(&content).unwrap();
        let end = u64::try_from(content.len()).unwrap();
        for copy in [copy_range, copy_through_memory] {
            let to = tempfile();
            copy(&from, &to, 7..end, 5).unwrap();
            let mut copied = vec![0xff; content.len() - 2];
            to.read_exact_at(&mut copied, 0).unwrap();
            assert_eq!(copied[..5], [0; 5]);
            assert!(copied[5..] == content[7..]);
            let error = copy(&from, &to, 7..end + 1, 5).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        }
    }

    /// Returns a file without a name.
    fn tempfile() -> File {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("kiln-copying-{}-{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let mut options = File::options();
        let file = options.read(true).write(true).create_new(true).open(&path);
        std::fs::remove_file(&path).unwrap();
        file.unwrap()
    }
}
