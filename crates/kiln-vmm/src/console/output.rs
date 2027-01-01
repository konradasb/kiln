//! The output file of a console.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Seek, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::time::Instant;

use kiln_event_loop::{Source, Sources, Token};
use kiln_units::ByteSize;
use rustix::fs::{CWD, FileType, Mode, OFlags, mknodat};
use rustix::io::Errno;
use rustix::termios::isatty;

use super::loss_note;
use super::pending_output::PendingOutput;
use super::unwritten_output::{UnwrittenOutput, is_full};
use crate::system;

/// The block size for holes in a file, in bytes.
const BLOCK_SIZE: u64 = 4096;

/// The output file of a console.
#[derive(Debug)]
pub struct ConsoleOutput(Place);

/// The kinds of output files.
#[derive(Debug)]
enum Place {
    /// A file that keeps all output. Writes may block, for example to a pipe.
    File(File),
    /// A file that keeps only the newest output.
    Shortened(ShortenedFile),
    /// A FIFO or a terminal, whose writes never block.
    NonBlocking(File),
}

impl ConsoleOutput {
    /// Returns the output to a file, a terminal or a pipe. With a size, a regular file keeps at
    /// least this much of the newest output, and not much more.
    ///
    /// # Errors
    ///
    /// Fails if the file system of the file does not support holes.
    pub fn file(file: File, keep: Option<ByteSize>) -> io::Result<Self> {
        Ok(Self(match keep {
            Some(keep) if system::type_and_size(&file)?.0.is_file() => {
                Place::Shortened(ShortenedFile::new(file, keep)?)
            }
            _ => Place::File(file),
        }))
    }

    /// Returns the output to the standard output of a program: a terminal, whose writes then never
    /// block, or anything else as for [`Self::file`]. A confined thread may not call this function.
    ///
    /// # Errors
    ///
    /// Fails if the file system of the file does not support holes.
    pub fn standard(file: File, keep: Option<ByteSize>) -> io::Result<Self> {
        if !isatty(&file) {
            return Self::file(file, keep);
        }
        Ok(Self(match reopen_terminal(&file) {
            Ok(terminal) => Place::NonBlocking(terminal),
            Err(error) => {
                // The terminal can belong to a different user, for example after `su`.
                log::debug!("writes to the terminal can block the console: {error}");
                Place::File(file)
            }
        }))
    }

    /// Returns the output to a FIFO, which is created if it does not exist. Readers can open and
    /// close the FIFO at any time.
    ///
    /// # Errors
    ///
    /// Fails if the path is not a FIFO, or if this process has no write permission.
    pub fn fifo(path: &Path) -> io::Result<Self> {
        match mknodat(CWD, path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        // The file is also open for reading, so that opening it does not wait for a reader, and a
        // write without a reader does not cause `SIGPIPE`. Kiln never reads from it.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
            .open(path)?;
        if file.metadata()?.file_type().is_fifo() {
            Ok(Self(Place::NonBlocking(file)))
        } else {
            let detail = "the path exists and is not a FIFO";
            Err(io::Error::new(ErrorKind::AlreadyExists, detail))
        }
    }
}

impl AsFd for ConsoleOutput {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match &self.0 {
            Place::File(file) | Place::NonBlocking(file) => file.as_fd(),
            Place::Shortened(file) => file.file.as_fd(),
        }
    }
}

impl ConsoleOutput {
    /// Returns the size of the newest output that the file keeps, or `None` if there is no limit.
    pub(crate) fn kept_size(&self) -> Option<ByteSize> {
        match &self.0 {
            Place::Shortened(file) => Some(ByteSize::from_bytes(file.keep)),
            Place::File(_) | Place::NonBlocking(_) => None,
        }
    }
}

/// The writer of the console output.
#[derive(Debug)]
pub(super) enum OutputWriter {
    /// A file that keeps all output. Writes may block.
    File(File, UnwrittenOutput),
    /// A file that keeps only the newest output. Writes may block.
    Shortened(ShortenedFile, UnwrittenOutput),
    /// A FIFO or a terminal, with a buffer for output that does not fit.
    NonBlocking {
        /// The file.
        file: Source<File>,
        /// The buffer.
        pending: PendingOutput,
    },
}

impl OutputWriter {
    /// Returns the writer. `token` identifies the event that a FIFO or a terminal has
    /// space again.
    pub(super) fn new(output: ConsoleOutput, sources: &Sources, token: Token) -> io::Result<Self> {
        Ok(match output.0 {
            Place::File(file) => Self::File(file, UnwrittenOutput::default()),
            Place::Shortened(file) => Self::Shortened(file, UnwrittenOutput::default()),
            Place::NonBlocking(file) => Self::NonBlocking {
                file: sources.add_writable(file, token)?,
                pending: PendingOutput::after(Vec::new()),
            },
        })
    }

    /// Writes output, preceded by a note if `lost` bytes were dropped before it.
    pub(super) fn print(&mut self, lost: u64, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::File(file, unwritten) => {
                unwritten.write_next(lost, bytes, |lost, bytes| write_all(file, lost, bytes))
            }
            Self::Shortened(file, unwritten) => {
                unwritten.write_next(lost, bytes, |lost, bytes| file.print(lost, bytes))
            }
            Self::NonBlocking { file, pending } => {
                pending.add(lost, bytes);
                pending.send(&**file)
            }
        }
    }

    /// Writes the remaining output, until the deadline.
    pub(super) fn finish(&mut self, deadline: Instant) {
        if let Self::NonBlocking { file, pending } = self {
            pending.finish(&**file, deadline);
        }
    }
}

/// Opens a terminal again in non-blocking mode. The original file description is shared with other
/// processes, such as the user's shell, which `O_NONBLOCK` would affect too.
fn reopen_terminal(terminal: &File) -> io::Result<File> {
    let flags = OFlags::NONBLOCK | OFlags::NOCTTY;
    OpenOptions::new()
        .write(true)
        .custom_flags(flags.bits().cast_signed())
        .open(system::path_of_terminal(terminal)?)
}

/// A file that keeps only the newest output.
///
/// The oldest output is replaced with a hole, which uses no disk space. The size of the file
/// increases without limit, but offsets stay valid: readers continue at their position, and no
/// second file is necessary.
#[derive(Debug)]
pub(super) struct ShortenedFile {
    /// The file.
    file: File,
    /// The size of the newest output to keep, in bytes.
    keep: u64,
    /// The offset of the end of the hole.
    hole_end: u64,
}

impl ShortenedFile {
    /// Returns a file that keeps this much output, including its current contents.
    fn new(file: File, keep: ByteSize) -> io::Result<Self> {
        let shortened = Self {
            keep: keep.as_u64(),
            hole_end: 0,
            file,
        };
        // Punches a hole after the end of the file, which removes no data. This detects a file
        // system without support for holes at the start.
        let (_, end) = system::type_and_size(&shortened.file)?;
        shortened.make_hole(end, BLOCK_SIZE)?;
        Ok(shortened)
    }

    /// Writes output. Removes the oldest output when the size of the data exceeds the limit by a
    /// quarter.
    fn print(&mut self, lost: &mut u64, bytes: &[u8]) -> io::Result<()> {
        write_all(&mut self.file, lost, bytes)?;
        let end = self.file.stream_position()?;
        if end < self.hole_end {
            // Another program has truncated the file, for example to rotate it.
            self.hole_end = 0;
        }
        let limit = self.keep.saturating_add(self.keep / 4);
        if end.saturating_sub(self.hole_end) > limit {
            let hole_end = end.saturating_sub(self.keep) / BLOCK_SIZE * BLOCK_SIZE;
            match self.make_hole(self.hole_end, hole_end.saturating_sub(self.hole_end)) {
                Ok(()) => self.hole_end = hole_end,
                // A hole can need space for metadata. The next output repeats the attempt, and a
                // full file system limits the size of the file until then.
                Err(error) if is_full(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Punches a hole, which frees the disk space.
    fn make_hole(&self, start: u64, size: u64) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        system::punch_hole(&self.file, start, size)
    }
}

/// Writes output, preceded by a note if `lost` bytes were dropped before it. Sets `lost` to 0 after
/// the note.
fn write_all(file: &mut File, lost: &mut u64, bytes: &[u8]) -> io::Result<()> {
    if *lost > 0 {
        file.write_all(loss_note(*lost).as_bytes())?;
        *lost = 0;
    }
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_truncated_file_keeps_its_limit() {
        const KEEP: u64 = 64 << 10;
        let files = TestDirectory::new("truncated-console");
        let path = files.join("console.log");
        let open = || OpenOptions::new().create(true).append(true).open(&path);
        let mut output = ShortenedFile::new(open().unwrap(), ByteSize::from_bytes(KEEP)).unwrap();
        let mut print = |count| {
            for _ in 0..count {
                output.print(&mut 0, &[b'x'; 4096]).unwrap();
            }
            (output.hole_end, output.file.metadata().unwrap().len())
        };
        let (hole_end, end) = print(100);
        assert!(hole_end > 4 * KEEP, "{hole_end} {end}");

        // `logrotate` does this with `copytruncate`.
        open().unwrap().set_len(0).unwrap();
        let (hole_end, end) = print(40);
        assert_eq!(end, 40 * 4096);
        assert!(
            (1..=KEEP + KEEP / 4).contains(&(end - hole_end)),
            "{hole_end}"
        );
    }
}
