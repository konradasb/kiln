//! Reads a log file that a VM is writing to.
//!
//! The VM can discard its oldest output, see `serial.keep`. This leaves a hole at the start of the
//! file, which would read as zeros.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use rustix::fs::{SeekFrom, seek};
use rustix::io::Errno;

/// The size of a single read.
const READ_SIZE: usize = 64 << 10;

/// The maximum size of a log excerpt in an error, in bytes.
const MAX_LAST_WORDS: u64 = 2048;

/// Returns the end of a log for an error text, or nothing if the file cannot be read. The size of a
/// log has no limit, so the start is not read.
pub(crate) fn last_words(log: &Path) -> String {
    let read = || {
        let file = File::open(log)?;
        let start = file.metadata()?.len().saturating_sub(MAX_LAST_WORDS);
        let mut words = Vec::new();
        seek(&file, SeekFrom::Start(start))?;
        file.take(MAX_LAST_WORDS).read_to_end(&mut words)?;
        io::Result::Ok(words)
    };
    String::from_utf8_lossy(&read().unwrap_or_default()).into_owned()
}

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
        // `logrotate` with `copytruncate` empties the file, and the process continues at its start.
        if self.file.metadata()?.len() < self.position {
            self.position = 0;
        }
        let mut bytes = vec![0; READ_SIZE];
        let mut gone = 0_u64;
        while let Some(start) = self.next_data() {
            let count = self.file.read_at(&mut bytes, start)?;
            // The range may have become a hole during the read.
            if self.next_data().is_some_and(|data| data != start) {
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
    fn next_data(&self) -> Option<u64> {
        match seek(&self.file, SeekFrom::Data(self.position)) {
            Ok(start) => Some(start),
            Err(Errno::NXIO) => None,
            // The file system does not support holes. Each one returns an error of its own, such as
            // `ENOTTY` for HFS+. If the file is unusable, the next read fails too.
            Err(_) => Some(self.position),
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn only_the_end_of_a_log_is_read() {
        let files = TestDirectory::new("last-words");
        let path = files.join("log");
        assert_eq!(last_words(&path), "");
        let log = File::create(&path).unwrap();
        log.write_all_at(b"short", 0).unwrap();
        assert_eq!(last_words(&path), "short");
        // This hole would not fit into the memory.
        let end = "end".repeat(1000);
        log.write_all_at(end.as_bytes(), 1 << 42).unwrap();
        assert_eq!(last_words(&path), end[end.len() - 2048..]);
    }

    #[test]
    fn a_truncated_log_is_read_from_its_start() {
        let files = TestDirectory::new("truncated-log");
        let path = files.join("log");
        let mut writer = File::options()
            .append(true)
            .create(true)
            .open(&path)
            .unwrap();
        writer.write_all(b"before the rotation").unwrap();
        let mut log = LogFile::open(&path).unwrap();
        let mut seen = Vec::new();
        assert_eq!(log.print_more(&mut seen).unwrap(), 0);
        writer.set_len(0).unwrap();
        writer.write_all(b"after").unwrap();
        assert_eq!(log.print_more(&mut seen).unwrap(), 0);
        assert_eq!(seen, b"before the rotationafter");
    }

    /// On macOS, this device refuses the search for data, as HFS+ does.
    #[test]
    fn a_file_system_without_holes_is_supported() {
        let mut log = LogFile::open(Path::new("/dev/null")).unwrap();
        assert_eq!(log.print_more(&mut Vec::new()).unwrap(), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn discarded_output_is_counted_and_not_printed() {
        use std::{env, fs, process};

        use rustix::fs::{FallocateFlags, fallocate};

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
