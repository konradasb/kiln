//! The side of the source, which sends the VM.

use std::io::{self, ErrorKind, Read, Write};
use std::ops::Range;
use std::time::{Duration, Instant};

use kiln_snapshot::{RecordReader, RecordWriter, Run, runs};

use crate::message::{GuestState, Hello, Message, Offer, Part, Reply};
use crate::{MigrationError, PROTOCOL_VERSION, Refusal};

/// The time after which a source without content sends a message. The destination gives up after
/// 10 s, and the source can need longer to read a large memory or disk that contains only zeros.
pub const MAX_SILENCE: Duration = Duration::from_secs(2);

/// A VM that the destination has accepted. The guest may run.
#[derive(Debug)]
pub struct DepartingVm<R, W: Write> {
    /// The replies of the destination.
    replies: RecordReader<R>,
    /// The messages to the destination.
    messages: RecordWriter<W>,
    /// The time of the last message about a disk.
    last_disk_message: Instant,
    /// The time after which a block of a disk is sent that could be omitted.
    max_silence: Duration,
}

/// A VM whose contents have all arrived. The guest is paused, and still belongs to the source.
#[derive(Debug)]
#[must_use = "the destination waits for the release of the VM"]
pub struct SentVm<R, W: Write>(DepartingVm<R, W>);

/// The result of a handover.
#[derive(Debug)]
#[must_use = "the source must know whether its guest may run"]
pub enum Handover {
    /// The VM belongs to the destination. The source must not run the guest again.
    Completed,
    /// The destination does not run the guest, and has given up everything that belongs to it. The
    /// guest can continue on the source.
    Refused(Refusal),
    /// The connection has failed before the destination could learn of the release. The guest can
    /// continue on the source.
    NotReleased(MigrationError),
    /// The connection has failed, and the destination may or may not run the guest.
    Unknown(MigrationError),
}

impl<R: Read, W: Write> DepartingVm<R, W> {
    /// Offers a VM to the destination, and waits until the destination has accepted it.
    ///
    /// # Errors
    ///
    /// Fails if the destination cannot run the VM, or if the connection fails.
    pub fn offer(replies: R, messages: W, offer: &Offer) -> Result<Self, MigrationError> {
        let mut vm = Self::new(replies, messages, MAX_SILENCE);
        let sent = vm.send_offer(offer);
        vm.explained(sent)?;
        match vm.read_reply()? {
            Reply::Accepted {} => Ok(vm),
            reply => Err(unexpected(reply)),
        }
    }

    /// Returns a VM without any messages.
    fn new(replies: R, messages: W, max_silence: Duration) -> Self {
        Self {
            replies: RecordReader::new(replies),
            messages: RecordWriter::new(messages),
            last_disk_message: Instant::now(),
            max_silence,
        }
    }

    /// Sends the first messages.
    fn send_offer(&mut self, offer: &Offer) -> io::Result<()> {
        self.messages.write_record(&Hello {
            protocol: PROTOCOL_VERSION,
            counter_hz: offer.counter_hz,
        })?;
        let bytes = size_of(&offer.outline);
        self.messages.write_record(&Message::Outline { bytes })?;
        self.messages.write_data(&offer.outline)?;
        self.messages.flush()
    }

    /// Sends the content of these parts of the memory, of which there are at most
    /// [`MAX_PARTS`](crate::MAX_PARTS). `write_content` writes exactly this content
    /// to the connection, in this order.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_memory(
        &mut self,
        parts: &[Range<u64>],
        write_content: impl FnOnce(&mut W) -> io::Result<()>,
    ) -> Result<(), MigrationError> {
        let parts = parts.iter().map(Part::of).collect();
        let sent = self.messages.write_record(&Message::Pages { parts });
        let sent = sent.and_then(|()| write_content(self.messages.output()?));
        self.explained(sent)
    }

    /// Reports that these parts of the memory contain zeros. There are at most
    /// [`MAX_PARTS`](crate::MAX_PARTS). A part that the destination has never
    /// received need not be reported.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_zeros(&mut self, parts: &[Range<u64>]) -> Result<(), MigrationError> {
        let parts = parts.iter().map(Part::of).collect();
        let sent = self.messages.write_record(&Message::Zeros { parts });
        // Nothing may follow for a long time.
        let sent = sent.and_then(|()| self.messages.flush());
        self.explained(sent)
    }

    /// Sends the content of sectors of an overlay, which is `data` in the same order. `disk` is the
    /// position of the disk in the list of the outline. There are at most
    /// [`MAX_PARTS`](crate::MAX_PARTS) parts with [`MAX_SECTORS`](crate::MAX_SECTORS) sectors in
    /// total.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_sectors(
        &mut self,
        disk: u32,
        parts: &[Range<u64>],
        data: &[u8],
    ) -> Result<(), MigrationError> {
        let parts = parts.iter().map(Part::of).collect();
        let sent = self
            .messages
            .write_record(&Message::Sectors { disk, parts });
        let sent = sent.and_then(|()| self.messages.write_data(data));
        self.explained(sent)
    }

    /// Reports that these sectors of an overlay contain zeros. The limits are those of
    /// [`Self::send_sectors`]. Unlike pages, sectors of zeros must always be reported, because the
    /// base can have other content.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_zero_sectors(
        &mut self,
        disk: u32,
        parts: &[Range<u64>],
    ) -> Result<(), MigrationError> {
        let parts = parts.iter().map(Part::of).collect();
        let sent = self
            .messages
            .write_record(&Message::ZeroSectors { disk, parts });
        // Nothing may follow for a long time, because the source can read many zeros before the
        // next record.
        let sent = sent.and_then(|()| self.messages.flush());
        self.explained(sent)
    }

    /// Waits until all sectors that were sent are durable on the destination.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination cannot store the sectors.
    pub fn sync_sectors(&mut self) -> Result<(), MigrationError> {
        let sent = self.messages.write_record(&Message::Sync {});
        let sent = sent.and_then(|()| self.messages.flush());
        self.explained(sent)?;
        match self.read_reply()? {
            Reply::Synced {} => Ok(()),
            reply => Err(unexpected(reply)),
        }
    }

    /// Sends the machine state. The memory and the overlays must be complete, and disks can follow.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_state(&mut self, state: &[u8]) -> Result<(), MigrationError> {
        let bytes = size_of(state);
        let sent = self.messages.write_record(&Message::State { bytes });
        let sent = sent.and_then(|()| self.messages.write_data(state));
        self.explained(sent)
    }

    /// Starts the contents of a disk, which have this size.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn begin_disk(&mut self, id: &str, bytes: u64) -> Result<(), MigrationError> {
        let id = id.to_owned();
        let sent = self.messages.write_record(&Message::Disk { id, bytes });
        self.last_disk_message = Instant::now();
        self.explained(sent)
    }

    /// Sends content of the current disk. Positions must increase. Blocks of zeros are omitted.
    /// After a long silence, an empty block shows the destination that this host still exists.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination has given up.
    pub fn send_disk_data(&mut self, position: u64, data: &[u8]) -> Result<(), MigrationError> {
        let mut has_content = false;
        let sent = runs(data).try_for_each(|run| match run {
            Run::Content(part) => {
                has_content = true;
                let position = position.saturating_add(widened(part.start));
                let content = data.get(part).ok_or(io::ErrorKind::InvalidInput)?;
                let bytes = size_of(content);
                self.messages
                    .write_record(&Message::Data { position, bytes })?;
                self.messages.write_data(content)
            }
            Run::Zeros(_) => Ok(()),
        });
        let is_overdue = !has_content && self.last_disk_message.elapsed() >= self.max_silence;
        let sent = sent.and_then(|()| {
            if is_overdue {
                let bytes = 0;
                self.messages
                    .write_record(&Message::Data { position, bytes })?;
                self.messages.flush()?;
            }
            Ok(())
        });
        if has_content || is_overdue {
            self.last_disk_message = Instant::now();
        }
        self.explained(sent)
    }

    /// Ends the contents, and waits until the destination has confirmed them.
    ///
    /// # Errors
    ///
    /// Fails if the connection fails, or if the destination cannot use the contents.
    pub fn finish(mut self) -> Result<SentVm<R, W>, MigrationError> {
        let sent = self.messages.write_record(&Message::End {});
        let sent = sent.and_then(|()| self.messages.flush());
        self.explained(sent)?;
        match self.read_reply()? {
            Reply::Received {} => Ok(SentVm(self)),
            reply => Err(unexpected(reply)),
        }
    }

    /// Replaces a failure to send with the reason that the destination has given, if there is one.
    ///
    /// The destination closes the connection after a refusal. After any other failure, such as an
    /// exceeded time limit, a reply would not explain the failure, and the wait for a reply could
    /// extend the pause of the guest.
    fn explained(&mut self, sent: io::Result<()>) -> Result<(), MigrationError> {
        let Err(error) = sent else {
            return Ok(());
        };
        if is_closed_by_destination(&error)
            && let Ok(Reply::Failed(refusal)) = self.replies.read_record()
        {
            return Err(MigrationError::Refused(refusal));
        }
        Err(error.into())
    }

    /// Waits for the next reply.
    fn read_reply(&mut self) -> Result<Reply, MigrationError> {
        Ok(self.replies.read_record()?)
    }
}

impl<R: Read, W: Write> SentVm<R, W> {
    /// Releases the VM, and waits until the destination has taken it over. The caller must have
    /// unlocked the disk images. Only [`Handover::Refused`] and [`Handover::NotReleased`] permit it
    /// to resume the guest.
    pub fn hand_over(mut self, guest: GuestState) -> Handover {
        let released = Message::Released { guest };
        let sent = self.0.messages.send_last_record(&released);
        // The destination ignores an incomplete message.
        match self.0.explained(sent) {
            Ok(()) => {}
            Err(MigrationError::Refused(refusal)) => return Handover::Refused(refusal),
            Err(error) => return Handover::NotReleased(error),
        }
        match self.0.read_reply() {
            Ok(Reply::TakenOver {}) => Handover::Completed,
            Ok(Reply::Failed(refusal)) => Handover::Refused(refusal),
            Ok(reply) => Handover::Unknown(unexpected(reply)),
            Err(error) => Handover::Unknown(error),
        }
    }
}

/// Returns whether a message could not be sent because the destination has closed the connection.
fn is_closed_by_destination(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
    )
}

/// Returns the error for a reply that does not belong here.
fn unexpected(reply: Reply) -> MigrationError {
    match reply {
        Reply::Failed(refusal) => MigrationError::Refused(refusal),
        _ => MigrationError::Damaged("the destination sent an unexpected reply"),
    }
}

/// Returns the length of the data.
fn size_of(data: &[u8]) -> u64 {
    widened(data.len())
}

/// Converts a length in memory.
fn widened(length: usize) -> u64 {
    u64::try_from(length).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    /// Returns the messages about a disk with 3 MiB of zeros that have left the buffer.
    fn messages(max_silence: Duration) -> String {
        const MIB: u64 = 1 << 20;
        let (mut destination, source) = UnixStream::pair().unwrap();
        let mut vm = DepartingVm::new(io::empty(), source, max_silence);
        vm.begin_disk("root", 3 * MIB).unwrap();
        for number in 0..3 {
            vm.send_disk_data(number * MIB, &vec![0; 1 << 20]).unwrap();
        }
        // `vm` still exists, so the buffer has not been written at its end.
        destination.set_nonblocking(true).unwrap();
        let mut messages = Vec::new();
        let end = destination.read_to_end(&mut messages).unwrap_err();
        assert_eq!(end.kind(), ErrorKind::WouldBlock);
        String::from_utf8(messages).unwrap()
    }

    #[test]
    fn a_long_silence_ends_with_an_empty_block() {
        assert_eq!(messages(Duration::MAX), "");
        let messages = messages(Duration::ZERO);
        let positions = [0, 1 << 20, 2 << 20];
        let blocks = positions
            .map(|position: u64| format!("{{\"data\":{{\"position\":{position},\"bytes\":0}}}}\n"));
        let start = "{\"disk\":{\"id\":\"root\",\"bytes\":3145728}}\n";
        assert_eq!(messages, format!("{start}{}", blocks.concat()));
    }

    #[test]
    fn sectors_of_zeros_are_reported_at_once() {
        let (mut destination, source) = UnixStream::pair().unwrap();
        let mut vm = DepartingVm::new(io::empty(), source, Duration::MAX);
        destination.set_nonblocking(true).unwrap();
        for sectors in [0..2048, 2048..4096] {
            vm.send_zero_sectors(0, &[sectors]).unwrap();
            assert!(destination.read(&mut [0; 1024]).unwrap() > 0);
        }
    }
}
