//! Messages of an untrusted source of a live migration.

use std::fs::File;
use std::io::{Read, Write};
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use arbitrary::Arbitrary;
use kiln_migration::{ArrivingVm, MigrationError, MigrationSink};
use kiln_snapshot::RecordWriter;
use serde_json::{Value, json};

/// The size of the guest memory.
const MEMORY_BYTES: usize = 16 << 10;

/// The size of the only copied overlay in sectors.
const OVERLAY_SECTORS: u16 = 40;

/// The size of a sector.
const SECTOR: usize = 512;

/// The size of the disk, whose ID is `disk0`.
const DISK_BYTES: u16 = 1000;

/// The input of the destination.
#[derive(Arbitrary, Debug)]
enum Input<'data> {
    /// Arbitrary bytes in place of all messages.
    Bytes(&'data [u8]),
    /// An arbitrary outline of the VM.
    Outline(&'data [u8]),
    /// Valid messages, which can contradict each other.
    Messages(Vec<Message<'data>>),
}

/// A message after the outline.
#[derive(Arbitrary, Debug)]
enum Message<'data> {
    /// Content of parts of the memory.
    Pages(Vec<(u16, &'data [u8])>),
    /// Zeros in the memory.
    Zeros(u16, u16),
    /// Content of parts of an overlay. Each part has a first sector, a number of sectors, and a
    /// value for all their bytes.
    Sectors(u8, Vec<(u16, u8, u8)>),
    /// Zeros in an overlay.
    ZeroSectors(u8, u16, u16),
    /// The request to make the overlays durable.
    Sync,
    /// The machine state.
    State(&'data [u8]),
    /// The start of a disk, which may be larger than the actual one.
    Disk(u16),
    /// Content of the disk.
    Data(u16, &'data [u8]),
    /// The end.
    End,
}

/// The contents that have arrived.
#[derive(Debug, Eq, PartialEq)]
struct Contents {
    /// The memory.
    memory: Vec<u8>,
    /// The disk.
    disk: Vec<u8>,
    /// The overlay.
    overlay: Vec<u8>,
}

/// Passes the messages to a destination.
pub fn migration(data: &[u8]) {
    match crate::input(data) {
        Some(Input::Bytes(bytes)) => drop(receive(bytes)),
        Some(Input::Outline(outline)) => check_outline(outline),
        Some(Input::Messages(messages)) => check_messages(&messages),
        None => {}
    }
}

/// Passes an outline to the VM process, which must accept or refuse it without a panic.
fn check_outline(outline: &[u8]) {
    let mut messages = Vec::new();
    begin(&mut RecordWriter::new(&mut messages), outline);
    let (mut source, destination) = UnixStream::pair().unwrap();
    // The buffer of the socket is larger than any input.
    source.set_nonblocking(true).unwrap();
    if source.write_all(&messages).is_err() {
        return;
    }
    source.shutdown(std::net::Shutdown::Write).unwrap();
    let destination = File::from(OwnedFd::from(destination));
    if let Ok(vm) = kiln_vmm::ArrivingVm::receive(destination) {
        let _ = vm.spec();
        vm.refuse("KILN-E0301", "not here");
    }
}

/// Sends the messages, and compares the contents with the messages that were sent.
fn check_messages(messages: &[Message<'_>]) {
    let mut bytes = Vec::new();
    let mut expected = Contents::empty();
    let mut is_complete = false;
    {
        let mut writer = RecordWriter::new(&mut bytes);
        begin(&mut writer, b"{}");
        for message in messages {
            send(&mut writer, message);
            if matches!(message, Message::End) {
                is_complete = true;
                break;
            }
            expected.apply(message);
        }
        writer.flush().unwrap();
    }
    if let Ok(contents) = receive(&bytes) {
        assert!(is_complete);
        assert_eq!(contents, expected);
    }
}

/// Writes the messages before the contents.
fn begin(writer: &mut RecordWriter<&mut Vec<u8>>, outline: &[u8]) {
    let bytes = outline.len();
    writer
        .write_record(&json!({ "kiln_migration": 1 }))
        .unwrap();
    let message = json!({ "outline": { "bytes": bytes } });
    writer.write_record(&message).unwrap();
    writer.write_data(outline).unwrap();
    writer.flush().unwrap();
}

/// Writes a message.
fn send(writer: &mut RecordWriter<&mut Vec<u8>>, message: &Message<'_>) {
    let (message, data): (Value, &[u8]) = match message {
        Message::Pages(parts) => {
            let lengths = parts.iter().map(|(position, data)| (position, data.len()));
            let lengths: Vec<_> = lengths.collect();
            let message = json!({ "pages": { "parts": lengths } });
            writer.write_record(&message).unwrap();
            for (_, data) in parts {
                writer.write_data(data).unwrap();
            }
            return;
        }
        Message::Zeros(position, bytes) => {
            (json!({ "zeros": { "parts": [[position, bytes]] } }), &[])
        }
        Message::Sectors(disk, parts) => {
            let lengths = parts.iter().map(|(first, count, _)| (first, count));
            let lengths: Vec<_> = lengths.collect();
            let message = json!({ "sectors": { "disk": disk, "parts": lengths } });
            writer.write_record(&message).unwrap();
            for (_, count, value) in parts {
                let data = vec![*value; usize::from(*count) * SECTOR];
                writer.write_data(&data).unwrap();
            }
            return;
        }
        Message::ZeroSectors(disk, first, count) => (
            json!({ "zero-sectors": { "disk": disk, "parts": [[first, count]] } }),
            &[],
        ),
        Message::Sync => (json!({ "sync": {} }), &[]),
        Message::State(state) => (json!({ "state": { "bytes": state.len() } }), state),
        Message::Disk(bytes) => (json!({ "disk": { "id": "disk0", "bytes": bytes } }), &[]),
        Message::Data(position, data) => (
            json!({ "data": { "position": position, "bytes": data.len() } }),
            data,
        ),
        Message::End => (json!({ "end": {} }), &[]),
    };
    writer.write_record(&message).unwrap();
    writer.write_data(data).unwrap();
}

/// Receives a VM like a destination that accepts every outline.
fn receive(messages: &[u8]) -> Result<Contents, MigrationError> {
    let (mut vm, _) = ArrivingVm::receive(messages, Vec::new())?;
    vm.accept()?;
    let mut contents = Contents::empty();
    vm.read_contents(&mut contents)?;
    Ok(contents)
}

impl Contents {
    /// Returns the contents before the first message.
    fn empty() -> Self {
        Self {
            memory: vec![0xa5; MEMORY_BYTES],
            disk: vec![0; DISK_BYTES.into()],
            overlay: vec![0xa5; usize::from(OVERLAY_SECTORS) * SECTOR],
        }
    }

    /// Applies a message without any checks. Parts outside the memory or disk have no effect.
    fn apply(&mut self, message: &Message<'_>) {
        let (target, position, data) = match message {
            Message::Pages(parts) => {
                for (position, data) in parts {
                    let target = self.memory.iter_mut().skip((*position).into());
                    target.zip(*data).for_each(|(byte, new)| *byte = *new);
                }
                return;
            }
            Message::Zeros(position, bytes) => {
                (&mut self.memory, position, vec![0; (*bytes).into()])
            }
            Message::Sectors(_, parts) => {
                for (first, count, value) in parts {
                    self.fill_sectors(*first, (*count).into(), *value);
                }
                return;
            }
            Message::ZeroSectors(_, first, count) => {
                return self.fill_sectors(*first, (*count).into(), 0);
            }
            Message::Data(position, data) => (&mut self.disk, position, data.to_vec()),
            Message::Disk(_) => return self.disk.fill(0),
            Message::Sync | Message::State(_) | Message::End => return,
        };
        for (byte, new) in target.iter_mut().skip((*position).into()).zip(data) {
            *byte = new;
        }
    }

    /// Fills sectors of the overlay.
    fn fill_sectors(&mut self, first: u16, count: usize, value: u8) {
        let start = usize::from(first) * SECTOR;
        let bytes = self.overlay.iter_mut().skip(start).take(count * SECTOR);
        bytes.for_each(|byte| *byte = value);
    }

    /// Returns sectors of the overlay.
    fn sectors(&mut self, disk: u32, sectors: &Range<u64>) -> Result<&mut [u8], MigrationError> {
        if disk != 0 || sectors.end > OVERLAY_SECTORS.into() {
            return Err(MigrationError::Damaged("another overlay"));
        }
        let bytes = u64::try_from(SECTOR).unwrap();
        let count = sectors.end - sectors.start;
        part_of(&mut self.overlay, sectors.start * bytes, count * bytes)
    }
}

/// Returns `part` of `whole` from this position.
fn part_of(whole: &mut [u8], position: u64, bytes: u64) -> Result<&mut [u8], MigrationError> {
    let start = usize::try_from(position).unwrap();
    let end = start.checked_add(usize::try_from(bytes).unwrap());
    let part = end.and_then(|end| whole.get_mut(start..end));
    part.ok_or(MigrationError::Damaged("outside"))
}

impl<R: Read> MigrationSink<R> for Contents {
    type Error = MigrationError;

    fn read_memory(
        &mut self,
        parts: &[Range<u64>],
        start: &[u8],
        connection: &mut R,
    ) -> Result<(), MigrationError> {
        let mut content = start.chain(connection);
        for part in parts {
            let bytes = part.end - part.start;
            content.read_exact(part_of(&mut self.memory, part.start, bytes)?)?;
        }
        Ok(())
    }

    fn clear_memory(&mut self, part: Range<u64>) -> Result<(), MigrationError> {
        part_of(&mut self.memory, part.start, part.end - part.start)?.fill(0);
        Ok(())
    }

    fn write_sectors(
        &mut self,
        disk: u32,
        sectors: Range<u64>,
        data: &[u8],
    ) -> Result<(), MigrationError> {
        // The protocol guarantees that the data has the size of the sectors.
        self.sectors(disk, &sectors)?.copy_from_slice(data);
        Ok(())
    }

    fn clear_sectors(&mut self, disk: u32, sectors: Range<u64>) -> Result<(), MigrationError> {
        self.sectors(disk, &sectors)?.fill(0);
        Ok(())
    }

    fn sync_sectors(&mut self) -> Result<(), MigrationError> {
        Ok(())
    }

    fn begin_disk(&mut self, id: &str, bytes: u64) -> Result<(), MigrationError> {
        if id != "disk0" || bytes > DISK_BYTES.into() {
            return Err(MigrationError::Damaged("another disk"));
        }
        self.disk.fill(0);
        Ok(())
    }

    fn write_disk(&mut self, position: u64, data: &[u8]) -> Result<(), MigrationError> {
        // The protocol guarantees that the content is within the size of the disk.
        let bytes = u64::try_from(data.len()).unwrap();
        let part = part_of(&mut self.disk, position, bytes).unwrap();
        part.copy_from_slice(data);
        Ok(())
    }
}
