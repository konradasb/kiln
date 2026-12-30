//! Reads a log file that a VM is writing to.
//!
//! The VM can discard its oldest output, see `serial.keep`. This leaves a hole at the start of the
//! file, which would read as zeros.

use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use rustix::fs::{SeekFrom, seek};
use rustix::io::Errno;

/// The size of a single read.
const READ_SIZE: usize = 64 << 10;

/// A log file with the current position.
#[derive(Debug)]
pub(crate) struct LogFile {
    /// The file.
    file: File,
    /// The end of the printed part.
    position: u64,
}

impl LogFile {
    /// Opens a file.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        Ok(Self { file, position: 0 })
    }

    /// Prints all new output. Returns the number of discarded bytes before it.
    pub(crate) fn print_more(&mut self, output: &mut dyn Write) -> io::Result<u64> {
        let mut bytes = vec![0; READ_SIZE];
        let mut gone = 0_u64;
        while let Some(start) = self.next_data()? {
            let count = self.file.read_at(&mut bytes, start)?;
            // The range may have become a hole during the read.
            if self.next_data()?.is_some_and(|data| data != start) {
                continue;
            }
            if count == 0 {
                break;
            }
            output.write_all(bytes.get(..count).unwrap_or_default())?;
            gone = gone.saturating_add(start.saturating_sub(self.position));
            let count = u64::try_from(count).unwrap_or(u64::MAX);
            self.position = start.saturating_add(count);
        }
        Ok(gone)
    }

    /// Returns the position of the next unread data, if there is any.
    fn next_data(&self) -> io::Result<Option<u64>> {
        match seek(&self.file, SeekFrom::Data(self.position)) {
            Ok(start) => Ok(Some(start)),
            Err(Errno::NXIO) => Ok(None),
            // The file system does not support holes.
            Err(Errno::INVAL) => Ok(Some(self.position)),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::{env, fs, process};

    use rustix::fs::{FallocateFlags, fallocate};

    use super::*;

    #[test]
    fn discarded_output_is_counted_and_not_printed() {
        let path = env::temp_dir().join(format!("kiln-log-{}", process::id()));
        let printed: Vec<u8> = (1..=250).cycle().take(300_000).collect();
        fs::write(&path, &printed).unwrap();
        let writer = File::options().append(true).open(&path).unwrap();
        let mut log = LogFile::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let make_hole = |start, size| {
            let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
            fallocate(&writer, flags, start, size).unwrap();
        };
        make_hole(0, 8192);
        let mut seen = Vec::new();
        assert_eq!(log.print_more(&mut seen).unwrap(), 8192);
        assert!(seen == printed[8192..]);
        seen.clear();
        assert_eq!(log.print_more(&mut seen).unwrap(), 0);
        assert_eq!(seen, b"");
        // Output that has been read already can be discarded without a loss.
        make_hole(8192, 65536);
        (&writer).write_all(b"more").unwrap();
        assert_eq!(log.print_more(&mut seen).unwrap(), 0);
        assert_eq!(seen, b"more");
    }
}
