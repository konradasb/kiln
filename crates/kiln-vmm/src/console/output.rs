//! The output file of a console.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Seek, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::Path;
use std::time::Instant;

use kiln_event_loop::{Source, Sources, Token};
use kiln_units::ByteSize;
use rustix::fs::{CWD, FallocateFlags, FileType, Mode, OFlags, fallocate, mknodat};
use rustix::io::Errno;
use rustix::termios::isatty;

use super::loss_note;
use super::pending_output::PendingOutput;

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
            Some(keep) if file.metadata()?.is_file() => {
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

    /// Returns a duplicate that refers to the same open file.
    pub(super) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self(match &self.0 {
            Place::File(file) => Place::File(file.try_clone()?),
            Place::Shortened(file) => Place::Shortened(file.try_clone()?),
            Place::NonBlocking(file) => Place::NonBlocking(file.try_clone()?),
        }))
    }
}

/// The writer of the console output.
#[derive(Debug)]
pub(super) enum OutputWriter {
    /// A file that keeps all output. Writes may block.
    File(File),
    /// A file that keeps only the newest output. Writes may block.
    Shortened(ShortenedFile),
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
            Place::File(file) => Self::File(file),
            Place::Shortened(file) => Self::Shortened(file),
            Place::NonBlocking(file) => Self::NonBlocking {
                file: sources.add_writable(file, token)?,
                pending: PendingOutput::after(Vec::new()),
            },
        })
    }

    /// Writes output, preceded by a note if `lost` bytes were dropped before it.
    pub(super) fn print(&mut self, lost: u64, bytes: &[u8]) -> io::Result<()> {
        match self {
            Self::File(file) => write_all(file, lost, bytes),
            Self::Shortened(file) => file.print(lost, bytes),
            Self::NonBlocking { file, pending } => {
                pending.add(lost, bytes);
                pending.send(&**file)
            }
        }
    }

    /// Writes the remaining output, until the deadline.
    pub(super) fn finish(self, deadline: Instant) {
        if let Self::NonBlocking { file, mut pending } = self {
            pending.finish(&*file, deadline);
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
        .open(format!("/proc/self/fd/{}", terminal.as_raw_fd()))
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
        let end = shortened.file.metadata()?.len();
        shortened.make_hole(end, BLOCK_SIZE)?;
        Ok(shortened)
    }

    /// Returns a duplicate that refers to the same open file. Its first hole covers the existing
    /// one again, which is harmless.
    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            file: self.file.try_clone()?,
            keep: self.keep,
            hole_end: self.hole_end,
        })
    }

    /// Writes output. Removes the oldest output when the size of the data exceeds the limit by a
    /// quarter.
    fn print(&mut self, lost: u64, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        write_all(&mut self.file, lost, bytes)?;
        let end = self.file.stream_position()?;
        let limit = self.keep.saturating_add(self.keep / 4);
        if end.saturating_sub(self.hole_end) > limit {
            let hole_end = end.saturating_sub(self.keep) / BLOCK_SIZE * BLOCK_SIZE;
            self.make_hole(self.hole_end, hole_end.saturating_sub(self.hole_end))?;
            self.hole_end = hole_end;
        }
        Ok(())
    }

    /// Punches a hole, which frees the disk space.
    fn make_hole(&self, start: u64, size: u64) -> io::Result<()> {
        if size == 0 {
            return Ok(());
        }
        let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
        Ok(fallocate(&self.file, flags, start, size)?)
    }
}

/// Writes output, preceded by a note if `lost` bytes were dropped before it.
fn write_all(file: &mut File, lost: u64, bytes: &[u8]) -> io::Result<()> {
    if lost > 0 {
        file.write_all(loss_note(lost).as_bytes())?;
    }
    file.write_all(bytes)
}
