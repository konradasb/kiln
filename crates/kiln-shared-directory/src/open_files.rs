//! Open files of the guest whose content the device transfers itself.
//!
//! The file server passes these files. Without them, each request would need a round trip to the
//! server.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;

use kiln_file_server::{Direction, FileGrant, FileReply, FileTransfer, FileUse};
use kiln_memory::GuestMemory;
use kiln_units::ByteSize;
use kiln_unix_socket::GuestDescriptors;
use kiln_virtio::{Chain, QueueError};

use crate::exchange::io_buffers;

/// The maximum number of files per shared directory. The descriptors count towards the limit of
/// the VM process.
const MAX_FILES: usize = 64;

/// The maximum size of a system call for a write.
///
/// If a file system supports large pages, Linux 6.12 touches all remaining source pages before it
/// copies each page. The time for a write is then quadratic in its size.
const WRITE_PIECE: ByteSize = ByteSize::from_kib(64);

/// The files that the guest used last.
#[derive(Debug)]
pub(crate) struct OpenFiles {
    /// The files, by the number of their handle in the file server.
    files: BTreeMap<u64, UsedFile>,
    /// The number of uses of all files.
    uses: u64,
    /// The file descriptors that the files can occupy.
    descriptors: GuestDescriptors,
}

/// A file, and the time of its last use.
#[derive(Debug)]
struct UsedFile {
    /// The file.
    file: GrantedFile,
    /// The value of [`OpenFiles::uses`] at the last use.
    last_use: u64,
}

/// A file with the permitted transfers.
#[derive(Debug)]
pub(crate) struct GrantedFile {
    /// The file.
    pub(crate) file: OwnedFd,
    /// The permitted transfers.
    pub(crate) grant: FileGrant,
}

/// The way to handle a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Route {
    /// The device has handled the request. The reply has this size.
    Completed(u32),
    /// The file server handles the request.
    Server,
    /// The file server handles the request, and passes the file with this handle.
    ServerWithFile(u64),
    /// The file server handles the request, which closes these files.
    ServerCloses(Closed),
}

/// The files that a request closes. The file server can use their handles for other files then.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Closed {
    /// The file with this handle.
    One(u64),
    /// All files.
    All,
}

impl Closed {
    /// Returns whether the file with this handle is closed.
    pub(crate) fn includes(self, handle: u64) -> bool {
        match self {
            Self::One(closed) => closed == handle,
            Self::All => true,
        }
    }
}

impl OpenFiles {
    /// Returns an empty set, whose files can occupy these file descriptors.
    pub(crate) fn new(descriptors: GuestDescriptors) -> Self {
        Self {
            files: BTreeMap::new(),
            uses: 0,
            descriptors,
        }
    }

    /// Adds a file. If there are too many, the least recently used one is closed. A file with a
    /// reserved descriptor is closed immediately, and the server continues to transfer its content.
    pub(crate) fn add(&mut self, handle: u64, file: GrantedFile) {
        if !self.descriptors.include(&file.file) {
            return;
        }
        let last_use = self.next_use();
        self.files.insert(handle, UsedFile { file, last_use });
        if self.files.len() > MAX_FILES {
            let unused = self.files.iter().min_by_key(|(_, file)| file.last_use);
            if let Some(handle) = unused.map(|(handle, _)| *handle) {
                self.files.remove(&handle);
            }
        }
    }

    /// Counts a use, and returns its number.
    fn next_use(&mut self) -> u64 {
        // An overflow would take centuries, and would only close another file.
        self.uses = self.uses.wrapping_add(1);
        self.uses
    }

    /// Closes all files.
    pub(crate) fn clear(&mut self) {
        self.files.clear();
    }

    /// Handles a request if it transfers content of one of the files. Closes the files that the
    /// request closes.
    ///
    /// # Errors
    ///
    /// Fails if a buffer is not in RAM.
    pub(crate) fn handle(
        &mut self,
        memory: &GuestMemory,
        chain: &Chain,
    ) -> Result<Route, QueueError> {
        let transfer = match file_use(memory, chain)? {
            FileUse::Transfer(transfer) => transfer,
            FileUse::Release(handle) => {
                self.files.remove(&handle);
                return Ok(Route::ServerCloses(Closed::One(handle)));
            }
            FileUse::ReleaseAll => {
                self.clear();
                return Ok(Route::ServerCloses(Closed::All));
            }
            FileUse::None => return Ok(Route::Server),
        };
        let last_use = self.next_use();
        let Some(used) = self.files.get_mut(&transfer.handle) else {
            return Ok(Route::ServerWithFile(transfer.handle));
        };
        used.last_use = last_use;
        let file = &used.file;
        if !file.grant.includes(transfer.direction) || !has_room(&transfer, chain) {
            return Ok(Route::Server);
        }
        let result = execute(&transfer, &file.file, memory, chain)?;
        let reply = transfer.reply(&result);
        let mut buffers = chain.writable();
        for part in [reply.header(), reply.payload()] {
            buffers.write(memory, part)?;
        }
        Ok(Route::Completed(reply.size()))
    }
}

/// Returns the effect of a request on the open files.
fn file_use(memory: &GuestMemory, chain: &Chain) -> Result<FileUse, QueueError> {
    let mut start = [0; FileUse::EXAMINED_SIZE];
    let mut request = chain.readable();
    let size = request.size().min(ByteSize::from_usize(start.len()));
    let (examined, _) = start.split_at_mut(size.as_usize());
    request.take(size)?.read_bytes(memory, examined)?;
    Ok(FileUse::of(&start))
}

/// Returns whether the buffers contain the complete request, and have room for the headers of its
/// reply. Otherwise, the file server determines the error.
fn has_room(transfer: &FileTransfer, chain: &Chain) -> bool {
    let needed = match transfer.direction {
        Direction::Read => ByteSize::ZERO,
        Direction::Write => ByteSize::from_bytes(transfer.size.into()),
    };
    let headers = ByteSize::from_usize(FileUse::EXAMINED_SIZE);
    let content = chain.readable().size().checked_sub(headers);
    content.is_some_and(|content| content >= needed)
        && chain.writable().size() >= ByteSize::from_usize(FileReply::MAX_HEADERS_SIZE)
}

/// Transfers the content. The outer error is a violation of the virtio protocol, and the inner one
/// is the result of the system calls.
fn execute(
    transfer: &FileTransfer,
    file: &OwnedFd,
    memory: &GuestMemory,
    chain: &Chain,
) -> Result<io::Result<u32>, QueueError> {
    let (mut content, headers) = match transfer.direction {
        Direction::Read => (chain.writable(), FileReply::HEADER_SIZE),
        Direction::Write => (chain.readable(), FileUse::EXAMINED_SIZE),
    };
    content.take(ByteSize::from_usize(headers))?;
    let size = ByteSize::from_bytes(transfer.size.into()).min(content.size());
    let mut content = content.take(size)?;
    if transfer.direction == Direction::Read {
        let mut buffers = io_buffers(memory, content, 0)?;
        let result = retry(|| buffers.read_from_position(file, transfer.offset));
        return Ok(result.and_then(count_of));
    }
    let mut written = 0_usize;
    while content.size() > ByteSize::ZERO {
        let piece = content.take(content.size().min(WRITE_PIECE))?;
        let buffers = io_buffers(memory, piece, 0)?;
        let position = transfer
            .offset
            .saturating_add(ByteSize::from_usize(written).as_u64());
        match retry(|| buffers.write_to_position(file, position)) {
            Ok(count) => {
                written = written.saturating_add(count.as_usize());
                if count < piece.size() {
                    break;
                }
            }
            Err(error) if written == 0 => return Ok(Err(error)),
            // The guest repeats the rest, and then receives the error.
            Err(_) => break,
        }
    }
    Ok(count_of(ByteSize::from_usize(written)))
}

/// Repeats a system call as long as signals interrupt it.
fn retry(mut call: impl FnMut() -> io::Result<ByteSize>) -> io::Result<ByteSize> {
    loop {
        match call() {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result,
        }
    }
}

/// Returns the number of transferred bytes as in a reply.
fn count_of(size: ByteSize) -> io::Result<u32> {
    u32::try_from(size.as_u64()).map_err(io::Error::other)
}
