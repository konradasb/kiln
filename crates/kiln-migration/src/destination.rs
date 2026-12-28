//! The side of the destination, which receives the VM.

use std::io::{Read, Write};
use std::ops::Range;

use kiln_snapshot::{RecordReader, RecordWriter};

use crate::message::{GuestState, Hello, MemoryPart, Message, Offer, Reply};
use crate::{
    MAX_MEMORY_PARTS, MAX_OUTLINE_BYTES, MAX_STATE_BYTES, MIGRATION_PROTOCOL, MigrationError,
    Refusal,
};

/// The maximum number of bytes passed to a sink at once.
const PIECE_BYTES: usize = 1 << 20;

/// A VM that the source offers or sends.
#[derive(Debug)]
pub struct ArrivingVm<R, W: Write> {
    /// The messages of the source.
    messages: RecordReader<R>,
    /// The replies to the source.
    replies: RecordWriter<W>,
}

/// A VM that the source has released. Its guest is paused on both hosts.
#[derive(Debug)]
#[must_use = "the source waits for a reply"]
pub struct TakenVm<R, W: Write> {
    /// The connection.
    connection: ArrivingVm<R, W>,
    /// The state of the guest before the migration.
    guest: GuestState,
}

/// The destination for the contents of a VM, which arrive on a connection of the type `R`.
pub trait MigrationSink<R> {
    /// The error of the sink.
    type Error: From<MigrationError>;

    /// Replaces parts of the memory with content of the same length in the same order. It consists
    /// of `start` and the following data on `connection`, of which exactly the rest must be read.
    /// The parts come from the source, and must be checked.
    ///
    /// # Errors
    ///
    /// Fails if the memory has no such parts, or if the connection fails.
    fn read_memory(
        &mut self,
        parts: &[Range<u64>],
        start: &[u8],
        connection: &mut R,
    ) -> Result<(), Self::Error>;

    /// Fills a part of the memory with zeros. The part comes from the source, and must be checked.
    ///
    /// # Errors
    ///
    /// Fails if the memory has no such part.
    fn clear_memory(&mut self, part: Range<u64>) -> Result<(), Self::Error>;

    /// Starts the contents of a disk with this size. Data that is not written later is zeros.
    ///
    /// # Errors
    ///
    /// Fails if the VM has no such disk, or if the sink cannot store it.
    fn begin_disk(&mut self, id: &str, bytes: u64) -> Result<(), Self::Error>;

    /// Stores content of the current disk. The content is within its size, and positions increase.
    ///
    /// # Errors
    ///
    /// Fails if the sink cannot store the content.
    fn write_disk(&mut self, position: u64, data: &[u8]) -> Result<(), Self::Error>;
}

/// The current disk of the contents.
#[derive(Clone, Copy, Debug)]
struct CurrentDisk {
    /// The size of its contents.
    size: u64,
    /// The end of the data so far.
    end: u64,
}

impl<R: Read, W: Write> ArrivingVm<R, W> {
    /// Waits for the offer of a VM, and returns it. The caller must then accept or refuse the VM.
    ///
    /// # Errors
    ///
    /// Fails if the other side does not send a VM that this version can receive.
    pub fn receive(messages: R, replies: W) -> Result<(Self, Offer), MigrationError> {
        let mut vm = Self {
            messages: RecordReader::new(messages),
            replies: RecordWriter::new(replies),
        };
        let hello = vm.messages.read_record::<Hello>();
        let hello = hello.map_err(|error| match error.into() {
            MigrationError::Damaged(problem) => MigrationError::NotAMigration(problem),
            error => error,
        })?;
        if hello.protocol > MIGRATION_PROTOCOL {
            return Err(MigrationError::TooNew(hello.protocol));
        }
        match vm.messages.read_record()? {
            Message::Outline { bytes } if bytes <= MAX_OUTLINE_BYTES => {
                let offer = Offer {
                    outline: vm.read_whole(bytes)?,
                    counter_hz: hello.counter_hz,
                };
                Ok((vm, offer))
            }
            _ => Err(MigrationError::Damaged("the outline is missing")),
        }
    }

    /// Accepts the VM, so that the source sends its contents. The memory must be allocated.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails.
    pub fn accept(&mut self) -> Result<(), MigrationError> {
        self.reply(&Reply::Accepted {})
    }

    /// Reports the reason why this host cannot run the VM. The connection is closed on return.
    pub fn refuse(mut self, refusal: Refusal) {
        // Without a connection, the source learns of the failure as well.
        let _ = self.reply(&Reply::Failed(refusal));
    }

    /// Passes the memory and the disks to `sink`, and returns after all contents have arrived. The
    /// caller must then confirm or refuse them.
    ///
    /// # Errors
    ///
    /// Fails if the connection ends early, if the messages are invalid, or if `sink` fails.
    pub fn read_contents<S: MigrationSink<R>>(
        &mut self,
        sink: &mut S,
    ) -> Result<Vec<u8>, S::Error> {
        let damaged = |problem| Err(MigrationError::Damaged(problem).into());
        let mut state = None;
        let mut disk: Option<CurrentDisk> = None;
        let mut piece = vec![0; PIECE_BYTES];
        loop {
            let message = self.messages.read_record();
            match message.map_err(MigrationError::from)? {
                Message::Pages { parts } if state.is_none() => {
                    let parts = checked_parts(&parts)?;
                    let start = piece.get_mut(..size_below(&parts, PIECE_BYTES));
                    let start = start.unwrap_or_default();
                    let length = self.messages.take_buffered(start);
                    let start = start.get(..length).unwrap_or_default();
                    sink.read_memory(&parts, start, self.messages.input())?;
                }
                Message::Zeros { parts } if state.is_none() => {
                    for part in checked_parts(&parts)? {
                        sink.clear_memory(part)?;
                    }
                }
                Message::State { bytes } if state.is_none() && bytes <= MAX_STATE_BYTES => {
                    state = Some(self.read_whole(bytes)?);
                }
                Message::Disk { id, bytes } if state.is_some() => {
                    sink.begin_disk(&id, bytes)?;
                    disk = Some(CurrentDisk {
                        size: bytes,
                        end: 0,
                    });
                }
                Message::Data { position, bytes } => {
                    let next = disk.and_then(|disk| disk.after(position, bytes));
                    let Some(next) = next else {
                        return damaged("a block of disk data is out of place");
                    };
                    disk = Some(next);
                    self.read_data(position, bytes, &mut piece, |position, data| {
                        sink.write_disk(position, data)
                    })?;
                }
                Message::End {} => {
                    return state.map_or_else(|| damaged("the machine state is missing"), Ok);
                }
                _ => return damaged("the source sent an unexpected message"),
            }
        }
    }

    /// Confirms the contents, and waits until the source has released the VM. The guest must not
    /// run before that.
    ///
    /// # Errors
    ///
    /// Fails if the source does not release the VM. The guest then belongs to the source.
    pub fn confirm(mut self) -> Result<TakenVm<R, W>, MigrationError> {
        self.reply(&Reply::Received {})?;
        match self.messages.read_record()? {
            Message::Released { guest } => Ok(TakenVm {
                connection: self,
                guest,
            }),
            _ => Err(MigrationError::Damaged("the source did not release the VM")),
        }
    }

    /// Sends a reply.
    fn reply(&mut self, reply: &Reply) -> Result<(), MigrationError> {
        self.replies.write_record(reply)?;
        Ok(self.replies.flush()?)
    }

    /// Reads content of this length into memory. Memory is allocated only for data that arrives,
    /// not for a length that the source claims.
    fn read_whole(&mut self, bytes: u64) -> Result<Vec<u8>, MigrationError> {
        let mut whole = Vec::new();
        let mut piece = vec![0; PIECE_BYTES];
        self.read_data(0, bytes, &mut piece, |_, data| {
            whole.extend_from_slice(data);
            Ok::<_, MigrationError>(())
        })?;
        Ok(whole)
    }

    /// Passes content of this length to `store` in pieces, with their positions.
    fn read_data<E: From<MigrationError>>(
        &mut self,
        position: u64,
        bytes: u64,
        piece: &mut [u8],
        mut store: impl FnMut(u64, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let overflow = MigrationError::Damaged("a block of data is out of place");
        let end = position.checked_add(bytes).ok_or(overflow)?;
        let mut position = position;
        while position < end {
            let left = usize::try_from(end.saturating_sub(position)).unwrap_or(usize::MAX);
            let size = left.min(piece.len());
            let piece = &mut piece[..size];
            let read = self.messages.read_data(piece);
            read.map_err(MigrationError::from)?;
            store(position, piece)?;
            position = position.saturating_add(u64::try_from(size).unwrap_or(u64::MAX));
        }
        Ok(())
    }
}

impl<R: Read, W: Write> TakenVm<R, W> {
    /// Returns the state of the guest before the migration.
    #[must_use]
    pub fn guest(&self) -> GuestState {
        self.guest
    }

    /// Reports that this host has taken over the VM. An error does not change that.
    ///
    /// # Errors
    ///
    /// Fails if the connection has failed. The source then keeps its paused copy of the VM.
    pub fn take_over(mut self) -> Result<(), MigrationError> {
        self.connection.reply(&Reply::TakenOver {})
    }

    /// Returns the VM to the source. The guest must not have run here, and the disk images must be
    /// unlocked.
    pub fn refuse(self, refusal: Refusal) {
        self.connection.refuse(refusal);
    }
}

/// Returns the parts of the memory in a message.
fn checked_parts(parts: &[MemoryPart]) -> Result<Vec<Range<u64>>, MigrationError> {
    let positions = parts.iter().map(|part| part.positions());
    let positions: Option<Vec<_>> = positions.collect();
    positions
        .filter(|parts| parts.len() <= MAX_MEMORY_PARTS)
        .ok_or(MigrationError::Damaged("a part of the memory is invalid"))
}

/// Returns the total size of these parts, or `limit` if they are larger.
fn size_below(parts: &[Range<u64>], limit: usize) -> usize {
    let sizes = parts
        .iter()
        .map(|part| part.end.saturating_sub(part.start))
        .fold(0, u64::saturating_add);
    usize::try_from(sizes).map_or(limit, |size| size.min(limit))
}

impl CurrentDisk {
    /// Returns the disk after a block of data, or `None` if the block is out of place.
    fn after(self, position: u64, bytes: u64) -> Option<Self> {
        let end = position.checked_add(bytes)?;
        (position >= self.end && end <= self.size).then_some(Self { end, ..self })
    }
}
