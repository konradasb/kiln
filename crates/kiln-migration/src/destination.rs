//! The side of the destination, which receives the VM.

use std::io::{Read, Write};
use std::ops::Range;

use kiln_snapshot::{RecordReader, RecordWriter};

use crate::message::{
    GuestState, Hello, MAX_OUTLINE_BYTES, MAX_STATE_BYTES, Message, Offer, Part, Reply,
};
use crate::{MAX_PARTS, MAX_SECTORS, MigrationError, PROTOCOL_VERSION, Refusal, SECTOR_BYTES};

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

    /// Stores the content of sectors of an overlay. `disk` is a position in the list of the
    /// outline. It and the sectors come from the source, and must be checked. `data` has the size
    /// of the sectors.
    ///
    /// # Errors
    ///
    /// Fails if there is no such overlay or sector, or if the sink cannot store the content.
    fn write_sectors(
        &mut self,
        disk: u32,
        sectors: Range<u64>,
        data: &[u8],
    ) -> Result<(), Self::Error>;

    /// Fills sectors of an overlay with zeros. `disk` and the sectors must be checked, as for
    /// [`Self::write_sectors`].
    ///
    /// # Errors
    ///
    /// Fails if there is no such overlay or sector, or if the sink cannot store the zeros.
    fn clear_sectors(&mut self, disk: u32, sectors: Range<u64>) -> Result<(), Self::Error>;

    /// Makes all sectors durable that were stored so far.
    ///
    /// # Errors
    ///
    /// Fails if the storage fails.
    fn sync_sectors(&mut self) -> Result<(), Self::Error>;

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
        if hello.protocol > PROTOCOL_VERSION {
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
        let _ = self.reply(&Reply::Failed(refusal.shortened()));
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
                    for part in checked_zeros(&parts)? {
                        sink.clear_memory(part)?;
                    }
                }
                message @ (Message::Sectors { .. }
                | Message::ZeroSectors { .. }
                | Message::Sync {})
                    if state.is_none() =>
                {
                    self.read_sectors(message, &mut piece, sink)?;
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

    /// Handles a message about the overlays. `piece` is a buffer of [`PIECE_BYTES`].
    fn read_sectors<S: MigrationSink<R>>(
        &mut self,
        message: Message,
        piece: &mut [u8],
        sink: &mut S,
    ) -> Result<(), S::Error> {
        match message {
            Message::Sectors { disk, parts } => {
                for sectors in checked_sectors(&parts)? {
                    let data = piece.get_mut(..size_in_bytes(&sectors));
                    let data = data.unwrap_or_default();
                    let read = self.messages.read_data(data);
                    read.map_err(MigrationError::from)?;
                    sink.write_sectors(disk, sectors, data)?;
                }
            }
            Message::ZeroSectors { disk, parts } => {
                for sectors in checked_sectors(&parts)? {
                    sink.clear_sectors(disk, sectors)?;
                }
            }
            _ => {
                sink.sync_sectors()?;
                self.reply(&Reply::Synced {})?;
            }
        }
        Ok(())
    }

    /// Confirms the contents, and waits until the source has released the VM. The guest must not
    /// run before that.
    ///
    /// # Errors
    ///
    /// Fails if the source does not release the VM in time. The guest then belongs to the source.
    /// The caller must refuse the returned VM, because the source may be about to release it. The
    /// source could otherwise not know that the guest does not run here.
    pub fn confirm(mut self) -> Result<TakenVm<R, W>, (Self, MigrationError)> {
        match self.released() {
            Ok(guest) => Ok(TakenVm {
                connection: self,
                guest,
            }),
            Err(error) => Err((self, error)),
        }
    }

    /// Confirms the contents, and waits for the release. Returns the state of the guest before the
    /// migration.
    fn released(&mut self) -> Result<GuestState, MigrationError> {
        self.reply(&Reply::Received {})?;
        match self.messages.read_record()? {
            Message::Released { guest } => Ok(guest),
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
fn checked_parts(parts: &[Part]) -> Result<Vec<Range<u64>>, MigrationError> {
    let positions = parts.iter().map(|part| part.positions());
    let positions: Option<Vec<_>> = positions.collect();
    positions
        .filter(|parts| parts.len() <= MAX_PARTS)
        .ok_or(MigrationError::Damaged("a part of the memory is invalid"))
}

/// Returns the parts of the memory in a message that contain zeros. Parts with content are limited
/// by the data that follows them. These could otherwise cover the whole memory many times.
fn checked_zeros(parts: &[Part]) -> Result<Vec<Range<u64>>, MigrationError> {
    let parts = checked_parts(parts)?;
    if parts.is_sorted_by(|part, next| part.end <= next.start) {
        Ok(parts)
    } else {
        Err(MigrationError::Damaged("parts of the memory overlap"))
    }
}

/// Returns the sectors of an overlay in a message, which fit into a buffer of [`PIECE_BYTES`].
fn checked_sectors(parts: &[Part]) -> Result<Vec<Range<u64>>, MigrationError> {
    let sectors = parts.iter().map(|part| part.positions());
    let sectors: Option<Vec<_>> = sectors.collect();
    sectors
        .filter(|parts| parts.len() <= MAX_PARTS && total(parts) <= MAX_SECTORS)
        .ok_or(MigrationError::Damaged("a part of an overlay is invalid"))
}

/// Returns the total length of these parts.
fn total(parts: &[Range<u64>]) -> u64 {
    let lengths = parts.iter().map(|part| part.end.saturating_sub(part.start));
    lengths.fold(0, u64::saturating_add)
}

/// Returns the size of checked sectors in bytes.
fn size_in_bytes(sectors: &Range<u64>) -> usize {
    let count = sectors.end.saturating_sub(sectors.start);
    usize::try_from(count.saturating_mul(SECTOR_BYTES)).unwrap_or(usize::MAX)
}

/// Returns the total size of these parts, or `limit` if they are larger.
fn size_below(parts: &[Range<u64>], limit: usize) -> usize {
    usize::try_from(total(parts)).map_or(limit, |size| size.min(limit))
}

impl CurrentDisk {
    /// Returns the disk after a block of data, or `None` if the block is out of place.
    fn after(self, position: u64, bytes: u64) -> Option<Self> {
        let end = position.checked_add(bytes)?;
        (position >= self.end && end <= self.size).then_some(Self { end, ..self })
    }
}
