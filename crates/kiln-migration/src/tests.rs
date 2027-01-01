//! Tests of both sides over a pair of sockets.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::ops::Range;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use kiln_snapshot::{RecordReader, RecordWriter};
use proptest::collection::vec;
use proptest::prelude::*;

use super::*;
use crate::message::{MAX_OUTLINE_BYTES, Reply};

/// The size of the memory in these tests.
const MEMORY_BYTES: usize = 1 << 20;

/// The size of the only overlay in these tests, in sectors.
const OVERLAY_SECTORS: usize = 4096;

/// The size of a sector.
const SECTOR: usize = 512;

/// The size of a page.
const PAGE: usize = 4096;

/// The contents of a VM.
#[derive(Debug, PartialEq)]
struct Contents {
    memory: Vec<u8>,
    disks: BTreeMap<String, Vec<u8>>,
    current: String,
    overlay: Vec<u8>,
    /// The number of requests to make the overlay durable.
    syncs: usize,
}

impl Default for Contents {
    fn default() -> Self {
        Self {
            memory: vec![0; MEMORY_BYTES],
            disks: BTreeMap::new(),
            current: String::new(),
            overlay: vec![0xa5; OVERLAY_SECTORS * SECTOR],
            syncs: 0,
        }
    }
}

impl Contents {
    /// Returns a part of the memory.
    fn part(&mut self, part: &Range<u64>) -> Result<&mut [u8], MigrationError> {
        let [start, end] = [part.start, part.end].map(|number| usize::try_from(number).unwrap());
        self.memory.get_mut(start..end).ok_or(OUTSIDE)
    }

    /// Returns these sectors of the overlay.
    fn sectors(&mut self, disk: u32, sectors: &Range<u64>) -> Result<&mut [u8], MigrationError> {
        let ends = [sectors.start, sectors.end].map(|number| usize::try_from(number).unwrap());
        let [start, end] = ends.map(|sector| sector.saturating_mul(SECTOR));
        let sectors = self.overlay.get_mut(start..end);
        sectors.filter(|_| disk == 0).ok_or(OUTSIDE)
    }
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
            content.read_exact(self.part(part)?)?;
        }
        Ok(())
    }

    fn clear_memory(&mut self, part: Range<u64>) -> Result<(), MigrationError> {
        self.part(&part)?.fill(0);
        Ok(())
    }

    fn write_sectors(
        &mut self,
        disk: u32,
        sectors: Range<u64>,
        data: &[u8],
    ) -> Result<(), MigrationError> {
        self.sectors(disk, &sectors)?.copy_from_slice(data);
        Ok(())
    }

    fn clear_sectors(&mut self, disk: u32, sectors: Range<u64>) -> Result<(), MigrationError> {
        self.sectors(disk, &sectors)?.fill(0);
        Ok(())
    }

    fn sync_sectors(&mut self) -> Result<(), MigrationError> {
        self.syncs += 1;
        Ok(())
    }

    fn begin_disk(&mut self, id: &str, bytes: u64) -> Result<(), MigrationError> {
        id.clone_into(&mut self.current);
        let contents = vec![0; usize::try_from(bytes).unwrap()];
        self.disks.insert(id.to_owned(), contents);
        Ok(())
    }

    fn write_disk(&mut self, position: u64, data: &[u8]) -> Result<(), MigrationError> {
        let start = usize::try_from(position).unwrap();
        let disk = self.disks.get_mut(&self.current).unwrap();
        disk[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
}

/// The error of the sink for positions outside the memory.
const OUTSIDE: MigrationError = MigrationError::Damaged("outside the memory");

/// The frequency of the counter in the offers of these tests.
const COUNTER_HZ: u64 = 2_000_000_000;

type Source = DepartingVm<UnixStream, UnixStream>;
type Destination = ArrivingVm<UnixStream, UnixStream>;

/// Returns two connected sockets, each as a reader and a writer.
fn connection() -> [(UnixStream, UnixStream); 2] {
    let (one, other) = UnixStream::pair().unwrap();
    [one, other].map(|socket| (socket.try_clone().unwrap(), socket))
}

/// Returns an offer with this outline.
fn offer(outline: &[u8]) -> Offer {
    Offer {
        outline: outline.to_vec(),
        counter_hz: Some(COUNTER_HZ),
    }
}

/// Runs both sides at the same time.
fn migrate<S: Send, D>(
    source: impl FnOnce(Result<Source, MigrationError>) -> S + Send,
    destination: impl FnOnce(Destination, Offer) -> D,
) -> (S, D) {
    let [(replies, messages), (incoming, outgoing)] = connection();
    thread::scope(|scope| {
        let source = scope.spawn(|| {
            let offered = DepartingVm::offer(replies, messages, &offer(b"outline"));
            source(offered)
        });
        let (vm, offer) = ArrivingVm::receive(incoming, outgoing).unwrap();
        let destination = destination(vm, offer);
        (source.join().unwrap(), destination)
    })
}

/// Returns the positions of these pages.
fn positions(pages: &Range<usize>) -> Range<u64> {
    let [start, end] = [pages.start, pages.end].map(|page| u64::try_from(page * PAGE).unwrap());
    start..end
}

/// Sends these pages of a memory.
fn send_pages<R: Read, W: Write>(
    vm: &mut DepartingVm<R, W>,
    memory: &[u8],
    pages: &[Range<usize>],
) {
    let parts: Vec<_> = pages.iter().map(positions).collect();
    let content = pages
        .iter()
        .map(|part| &memory[part.start * PAGE..part.end * PAGE]);
    let content: Vec<&[u8]> = content.collect();
    vm.send_memory(&parts, |connection| connection.write_all(&content.concat()))
        .unwrap();
}

fn refusal() -> Refusal {
    Refusal {
        code: "KILN-E0301".to_owned(),
        detail: "the disk is missing".to_owned(),
    }
}

/// Sends a VM without memory, and returns the result of the handover.
fn hand_over(vm: Result<Source, MigrationError>) -> Handover {
    let mut vm = vm.unwrap();
    vm.send_state(b"state").unwrap();
    vm.finish().unwrap().hand_over(GuestState::Running)
}

#[test]
fn a_vm_arrives_with_its_latest_contents() {
    let mut memory = vec![0; MEMORY_BYTES];
    memory[PAGE..3 * PAGE].fill(1);
    let first = memory.clone();
    // The guest clears one page and writes another one after the first pass.
    memory[PAGE..2 * PAGE].fill(0);
    memory[9 * PAGE] = 7;
    let disk = [&[0; PAGE][..], &[5; 100]].concat();
    let (outcome, (state, contents)) = migrate(
        |vm| {
            let mut vm = vm.unwrap();
            send_pages(&mut vm, &first, &[0..4, 7..256]);
            send_pages(&mut vm, &memory, &[9..10, 2..3]);
            vm.send_zeros(&[positions(&(1..2))]).unwrap();
            vm.send_state(b"state").unwrap();
            vm.begin_disk("root", 2 * 4096).unwrap();
            vm.send_disk_data(0, &disk).unwrap();
            vm.begin_disk("empty", 0).unwrap();
            vm.finish().unwrap().hand_over(GuestState::Running)
        },
        |mut vm, offered| {
            assert_eq!(offered, offer(b"outline"));
            vm.accept().unwrap();
            let mut contents = Contents::default();
            let state = vm.read_contents(&mut contents).unwrap();
            vm.confirm().unwrap().take_over().unwrap();
            (state, contents)
        },
    );
    assert!(matches!(outcome, Handover::Completed), "{outcome:?}");
    assert_eq!(state, b"state");
    assert!(contents.memory == memory);
    let mut expected = disk;
    expected.resize(2 * PAGE, 0);
    assert!(contents.disks["root"] == expected);
    assert_eq!(contents.disks["empty"].len(), 0);
}

#[test]
fn sectors_of_an_overlay_arrive_between_the_pages() {
    let (outcome, contents) = migrate(
        |vm| {
            let mut vm = vm.unwrap();
            let data = [[1; SECTOR], [2; SECTOR], [3; SECTOR]].concat();
            vm.send_sectors(0, &[4..6, 9..10], &data).unwrap();
            send_pages(&mut vm, &vec![7; MEMORY_BYTES], &[0..1, 2..3]);
            vm.send_zero_sectors(0, &[5..6, 20..22]).unwrap();
            vm.sync_sectors().unwrap();
            vm.send_sectors(0, &[21..22, 30..31], &[4; 2 * SECTOR])
                .unwrap();
            vm.sync_sectors().unwrap();
            vm.send_state(b"state").unwrap();
            vm.finish().unwrap().hand_over(GuestState::Running)
        },
        |mut vm, _| {
            vm.accept().unwrap();
            let mut contents = Contents::default();
            vm.read_contents(&mut contents).unwrap();
            vm.confirm().unwrap().take_over().unwrap();
            contents
        },
    );
    assert!(matches!(outcome, Handover::Completed), "{outcome:?}");
    let mut expected = Contents::default().overlay;
    for (sector, value) in [(4, 1), (5, 0), (9, 3), (20, 0), (21, 4), (30, 4)] {
        expected[sector * SECTOR..][..SECTOR].fill(value);
    }
    assert!(contents.overlay == expected);
    assert_eq!(contents.memory[..PAGE], [7; PAGE]);
    assert_eq!(contents.syncs, 2);
}

#[test]
fn a_destination_can_refuse_a_vm_before_its_memory() {
    let (error, ()) = migrate(Result::unwrap_err, |vm, _| vm.refuse(refusal()));
    assert!(matches!(&error, MigrationError::Refused(reason) if *reason == refusal()));
    assert_eq!(error.code(), ErrorCode::MigrationRefused);
}

#[test]
fn a_long_reason_arrives_shortened() {
    // Each of these characters needs a different number of bytes in the reply.
    for character in ['a', '"', '\u{1}', 'ž'] {
        let detail = character.to_string().repeat(10_000);
        let sent = Refusal {
            detail: detail.clone(),
            ..refusal()
        };
        let (error, ()) = migrate(Result::unwrap_err, |vm, _| vm.refuse(sent));
        let MigrationError::Refused(reason) = error else {
            panic!("{error}");
        };
        assert_eq!(reason.code, refusal().code);
        let expected = format!("{} ({})", reason.detail, reason.code);
        assert_eq!(reason.to_string(), expected);
        let start = reason.detail.strip_suffix('…').unwrap();
        assert!(start.len() > 500 && detail.starts_with(start), "{start}");
    }
}

#[test]
fn a_source_learns_why_the_destination_gave_up() {
    let (error, ()) = migrate(
        |vm| {
            let mut vm = vm.unwrap();
            let data = vec![1; MEMORY_BYTES];
            loop {
                let part = positions(&(0..256));
                let sent = vm.send_memory(&[part], |connection| connection.write_all(&data));
                if let Err(error) = sent {
                    return error;
                }
            }
        },
        |mut vm, _| {
            vm.accept().unwrap();
            vm.refuse(refusal());
        },
    );
    // The host may discard the reply together with the data that the destination has not read.
    assert!(
        matches!(
            error,
            MigrationError::Refused(_) | MigrationError::Connection(_)
        ),
        "{error}"
    );
}

#[test]
fn a_failure_to_send_is_only_explained_by_a_closed_connection() {
    let mut replies = Vec::new();
    let mut destination = RecordWriter::<_, ()>::new(&mut replies);
    for reply in [Reply::Accepted {}, Reply::Failed(refusal())] {
        destination.write_record(&reply).unwrap();
    }
    destination.flush().unwrap();
    drop(destination);
    for (kind, is_explained) in [
        (ErrorKind::BrokenPipe, true),
        (ErrorKind::ConnectionReset, true),
        // The destination may be silent for long, and the guest may be paused.
        (ErrorKind::WouldBlock, false),
        (ErrorKind::TimedOut, false),
        (ErrorKind::OutOfMemory, false),
    ] {
        let mut vm = DepartingVm::offer(&replies[..], Vec::new(), &offer(b"{}")).unwrap();
        let sent = vm.send_memory(&[positions(&(0..1))], |_| Err(kind.into()));
        match sent.unwrap_err() {
            MigrationError::Refused(_) => assert!(is_explained, "{kind}"),
            error => assert!(!is_explained, "{kind}: {error}"),
        }
    }
}

/// A connection whose time limit is exceeded once it has accepted this number of bytes.
struct SlowConnection(usize);

impl Write for SlowConnection {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.checked_sub(data.len()).ok_or(ErrorKind::TimedOut)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_source_does_not_wait_for_the_reply_to_a_lost_request() {
    let mut offered = Vec::new();
    let replies = &b"{\"accepted\":{}}\n{\"synced\":{}}\n"[..];
    drop(DepartingVm::offer(replies, &mut offered, &offer(b"{}")).unwrap());
    let connection = SlowConnection(offered.len());
    let mut vm = DepartingVm::offer(replies, connection, &offer(b"{}")).unwrap();
    let error = vm.sync_sectors().unwrap_err();
    assert!(matches!(error, MigrationError::Connection(_)), "{error}");
}

#[test]
fn a_vm_can_return_to_its_source_after_the_release() {
    let (outcome, ()) = migrate(hand_over, |mut vm, _| {
        vm.accept().unwrap();
        vm.read_contents(&mut Contents::default()).unwrap();
        vm.confirm().unwrap().refuse(refusal());
    });
    assert!(matches!(outcome, Handover::Refused(reason) if reason == refusal()));
}

#[test]
fn a_connection_lost_after_the_release_leaves_the_outcome_unknown() {
    let (outcome, ()) = migrate(hand_over, |mut vm, _| {
        vm.accept().unwrap();
        vm.read_contents(&mut Contents::default()).unwrap();
        drop(vm.confirm().unwrap());
    });
    assert!(matches!(outcome, Handover::Unknown(_)), "{outcome:?}");
}

/// Hands a VM over after the destination has given up the wait for its release, and has then done
/// this.
fn hand_over_after(reaction: impl FnOnce(Destination)) -> Handover {
    let [(replies, messages), (incoming, outgoing)] = connection();
    let (reacted, has_reacted) = mpsc::channel();
    thread::scope(|scope| {
        let source = scope.spawn(move || {
            let mut vm = DepartingVm::offer(replies, messages, &offer(b"outline")).unwrap();
            vm.send_state(b"state").unwrap();
            let vm = vm.finish().unwrap();
            has_reacted.recv().unwrap();
            vm.hand_over(GuestState::Running)
        });
        let socket = incoming.try_clone().unwrap();
        let (mut vm, _) = ArrivingVm::receive(incoming, outgoing).unwrap();
        vm.accept().unwrap();
        vm.read_contents(&mut Contents::default()).unwrap();
        let patience = Duration::from_millis(10);
        socket.set_read_timeout(Some(patience)).unwrap();
        drop(socket);
        let (vm, error) = vm.confirm().unwrap_err();
        assert!(matches!(error, MigrationError::Connection(_)), "{error}");
        reaction(vm);
        reacted.send(()).unwrap();
        source.join().unwrap()
    })
}

#[test]
fn a_vm_stays_at_the_source_if_the_destination_ends_before_the_release() {
    let outcome = hand_over_after(drop);
    assert!(matches!(outcome, Handover::NotReleased(_)), "{outcome:?}");
}

#[test]
fn a_late_release_finds_the_reason_of_the_destination() {
    let outcome = hand_over_after(|vm| vm.refuse(refusal()));
    assert!(matches!(outcome, Handover::Refused(reason) if reason == refusal()));
}

/// The network can deliver the release although the destination has given up already.
#[test]
fn a_release_that_crosses_a_refusal_returns_the_vm() {
    let replies = [
        Reply::Accepted {},
        Reply::Received {},
        Reply::Failed(refusal()),
    ];
    let mut bytes = Vec::new();
    let mut destination = RecordWriter::<_, ()>::new(&mut bytes);
    for reply in &replies {
        destination.write_record(reply).unwrap();
    }
    drop(destination);
    let vm = DepartingVm::offer(&bytes[..], Vec::new(), &offer(b"{}")).unwrap();
    let outcome = vm.finish().unwrap().hand_over(GuestState::Running);
    assert!(matches!(outcome, Handover::Refused(reason) if reason == refusal()));
}

/// A connection that accepts nothing for a while, and then continues.
struct StalledConnection<'test> {
    /// Everything that was accepted.
    sent: &'test RefCell<Vec<u8>>,
    /// The number of bytes until the connection stalls once.
    left: &'test Cell<usize>,
}

impl Write for StalledConnection<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let count = self.left.get().min(data.len());
        if count == 0 {
            self.left.set(usize::MAX);
            return Err(ErrorKind::TimedOut.into());
        }
        self.left.set(self.left.get() - count);
        self.sent.borrow_mut().extend(&data[..count]);
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The source resumes its guest in this case, so the destination must never receive the release.
#[test]
fn a_release_that_was_not_sent_never_arrives() {
    let replies = &b"{\"accepted\":{}}\n{\"received\":{}}\n"[..];
    let release = "{\"released\":{\"guest\":\"running\"}}\n";
    for accepted in 0..release.len() {
        let (sent, left) = (RefCell::default(), Cell::new(usize::MAX));
        let (sent, left) = (&sent, &left);
        let connection = StalledConnection { sent, left };
        let vm = DepartingVm::offer(replies, connection, &offer(b"{}")).unwrap();
        let vm = vm.finish().unwrap();
        left.set(accepted);
        let before = sent.borrow().len();
        let outcome = vm.hand_over(GuestState::Running);
        assert!(matches!(outcome, Handover::NotReleased(_)), "{outcome:?}");
        assert_eq!(sent.borrow()[before..], release.as_bytes()[..accepted]);
    }
}

#[test]
fn a_vm_is_not_taken_without_a_release() {
    let ((), result) = migrate(
        |vm| {
            let mut vm = vm.unwrap();
            vm.send_state(b"state").unwrap();
            drop(vm.finish().unwrap());
        },
        |mut vm, _| {
            vm.accept().unwrap();
            vm.read_contents(&mut Contents::default()).unwrap();
            vm.confirm().map(drop).map_err(|(_, error)| error)
        },
    );
    result.unwrap_err();
}

/// Passes these bytes to a destination, which accepts every outline.
fn receive(bytes: &[u8]) -> Result<Contents, MigrationError> {
    let (mut vm, _) = ArrivingVm::receive(bytes, Vec::new())?;
    vm.accept()?;
    let mut contents = Contents::default();
    vm.read_contents(&mut contents)?;
    Ok(contents)
}

/// Returns the messages of a small VM, up to the end of its contents.
fn messages() -> Vec<u8> {
    /// Replies like a destination that accepts everything.
    const REPLIES: &[u8] = b"{\"accepted\":{}}\n{\"synced\":{}}\n{\"received\":{}}\n";
    let mut bytes = Vec::new();
    let mut vm = DepartingVm::offer(REPLIES, &mut bytes, &offer(b"{}")).unwrap();
    send_pages(&mut vm, &[3; 4 * PAGE], &[0..2, 3..4]);
    vm.send_zeros(&[positions(&(0..1))]).unwrap();
    vm.send_sectors(0, &[1..2, 5..6], &[2; 2 * SECTOR]).unwrap();
    vm.send_zero_sectors(0, &[2..3, 5..6]).unwrap();
    vm.sync_sectors().unwrap();
    vm.send_state(b"state").unwrap();
    vm.begin_disk("root", 100).unwrap();
    vm.send_disk_data(0, &[1; 100]).unwrap();
    drop(vm.finish().unwrap());
    bytes
}

#[test]
fn messages_out_of_order_are_refused() {
    let start = "{\"kiln_migration\":1}\n{\"outline\":{\"bytes\":0}}\n";
    for (rest, problem) in [
        ("{\"end\":{}}\n", "state is missing"),
        ("{\"disk\":{\"id\":\"a\",\"bytes\":0}}\n", "unexpected"),
        ("{\"data\":{\"position\":0,\"bytes\":0}}\n", "out of place"),
        ("{\"released\":{\"guest\":\"paused\"}}\n", "unexpected"),
        ("{\"outline\":{\"bytes\":0}}\n", "unexpected"),
        (
            "{\"state\":{\"bytes\":0}}\n{\"pages\":{\"parts\":[]}}\n",
            "unexpected",
        ),
        (
            "{\"state\":{\"bytes\":0}}\n{\"zeros\":{\"parts\":[]}}\n",
            "unexpected",
        ),
        (
            "{\"state\":{\"bytes\":18446744073709551615}}\n",
            "unexpected",
        ),
        (
            "{\"pages\":{\"parts\":[[18446744073709551615,1]]}}\n",
            "part of the memory is invalid",
        ),
        ("{\"pages\":{\"parts\":[[0,0],[1048576,1]]}}\n", "outside"),
        ("{\"zeros\":{\"parts\":[[1048576,1]]}}\n", "outside"),
        (
            "{\"zeros\":{\"parts\":[[0,8192],[4096,4096]]}}\n",
            "overlap",
        ),
        ("{\"state\":{\"bytes\":0}}\n{\"sync\":{}}\n", "unexpected"),
        (
            "{\"state\":{\"bytes\":0}}\n{\"sectors\":{\"disk\":0,\"parts\":[]}}\n",
            "unexpected",
        ),
        (
            "{\"sectors\":{\"disk\":0,\"parts\":[[18446744073709551615,1]]}}\n",
            "part of an overlay is invalid",
        ),
        (
            "{\"sectors\":{\"disk\":0,\"parts\":[[0,2048],[4000,1]]}}\n",
            "part of an overlay is invalid",
        ),
        (
            "{\"zero-sectors\":{\"disk\":0,\"parts\":[[0,2049]]}}\n",
            "part of an overlay is invalid",
        ),
        (
            "{\"zero-sectors\":{\"disk\":0,\"parts\":[[4096,1]]}}\n",
            "outside",
        ),
        (
            "{\"zero-sectors\":{\"disk\":1,\"parts\":[[0,1]]}}\n",
            "outside",
        ),
        ("", "before its last record"),
    ] {
        let error = receive(format!("{start}{rest}").as_bytes()).unwrap_err();
        assert!(error.to_string().contains(problem), "{rest}: {error}");
    }
}

#[test]
fn a_large_outline_is_refused_before_its_content() {
    for bytes in [MAX_OUTLINE_BYTES + 1, u64::MAX] {
        let start = format!("{{\"kiln_migration\":1}}\n{{\"outline\":{{\"bytes\":{bytes}}}}}\n");
        let error = receive(start.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("outline is missing"), "{error}");
    }
}

#[test]
fn data_outside_the_rest_of_a_disk_is_refused() {
    let start = "{\"kiln_migration\":1}\n{\"outline\":{\"bytes\":0}}\n{\"state\":{\"bytes\":0}}\n";
    let data = |position: u64, bytes: u64| {
        let content = "x".repeat(usize::try_from(bytes.min(10)).unwrap());
        format!("{{\"data\":{{\"position\":{position},\"bytes\":{bytes}}}}}\n{content}")
    };
    let receive = |blocks: &[String]| {
        let disk = "{\"disk\":{\"id\":\"root\",\"bytes\":10}}\n";
        receive(format!("{start}{disk}{}{{\"end\":{{}}}}\n", blocks.concat()).as_bytes())
    };
    let contents = receive(&[data(0, 4), data(6, 4)]).unwrap();
    assert_eq!(contents.disks["root"], b"xxxx\0\0xxxx");
    // Beyond the end, and before the end of the previous block.
    for blocks in [
        &[data(0, 11)][..],
        &[data(10, 1)],
        &[data(1, u64::MAX)],
        &[data(0, 4), data(3, 1)],
        &[data(5, 5), data(0, 5)],
    ] {
        let error = receive(blocks).unwrap_err();
        assert!(error.to_string().contains("out of place"), "{error}");
    }
}

#[test]
fn a_message_with_the_most_parts_fits_into_a_line() {
    let starts = (1_u64 << 60..).step_by(1 << 20).take(MAX_PARTS);
    let parts: Vec<_> = starts.map(|start| start..start + (1 << 20)).collect();
    let mut bytes = Vec::new();
    let accepted = &b"{\"accepted\":{}}\n"[..];
    let mut vm = DepartingVm::offer(accepted, &mut bytes, &offer(b"{}")).unwrap();
    vm.send_zeros(&parts).unwrap();
    drop(vm);
    let error = receive(&bytes).unwrap_err().to_string();
    assert!(error.contains("outside"), "{error}");
    let parts = vec![1 << 55..(1 << 55) + 16; MAX_PARTS];
    let mut bytes = Vec::new();
    let mut vm = DepartingVm::offer(accepted, &mut bytes, &offer(b"{}")).unwrap();
    vm.send_zero_sectors(u32::MAX, &parts).unwrap();
    drop(vm);
    let error = receive(&bytes).unwrap_err().to_string();
    assert!(error.contains("outside"), "{error}");
    let many = vec!["[0,0]"; MAX_PARTS + 1].join(",");
    let start = "{\"kiln_migration\":1}\n{\"outline\":{\"bytes\":0}}\n";
    let error = receive(format!("{start}{{\"zeros\":{{\"parts\":[{many}]}}}}\n").as_bytes());
    assert!(error.unwrap_err().to_string().contains("invalid"));
}

#[test]
fn a_later_protocol_and_other_input_are_told_apart() {
    let error = receive(b"{\"kiln_migration\":2,\"new\":{}}\n").unwrap_err();
    assert!(matches!(error, MigrationError::TooNew(2)), "{error}");
    let error = receive(b"GET / HTTP/1.1\r\n").unwrap_err();
    assert!(matches!(error, MigrationError::NotAMigration(_)), "{error}");
}

#[test]
fn the_offer_of_an_earlier_version_has_no_counter_frequency() {
    let messages = &b"{\"kiln_migration\":1}\n{\"outline\":{\"bytes\":2}}\n{}"[..];
    let (_, offered) = ArrivingVm::receive(messages, Vec::new()).unwrap();
    let expected = Offer {
        counter_hz: None,
        ..offer(b"{}")
    };
    assert_eq!(offered, expected);
}

#[test]
fn an_earlier_version_can_read_an_offer() {
    /// The first message in Kiln 1.0.
    #[derive(serde::Deserialize)]
    struct Hello {
        kiln_migration: u32,
    }
    let bytes = messages();
    let first = RecordReader::<_, ()>::new(&bytes[..])
        .read_record::<Hello>()
        .unwrap();
    assert_eq!(first.kiln_migration, 1);
    // Kiln 1.0 refuses unknown fields in every other message.
    let second = bytes.split(|byte| *byte == b'\n').nth(1).unwrap();
    assert_eq!(second, b"{\"outline\":{\"bytes\":2}}");
}

proptest! {
    #[test]
    fn an_early_end_never_goes_unnoticed(length: prop::sample::Index) {
        let bytes = messages();
        prop_assert!(receive(&bytes).is_ok());
        prop_assert!(receive(&bytes[..length.index(bytes.len())]).is_err());
    }

    #[test]
    fn arbitrary_input_causes_no_panic(bytes in vec(any::<u8>(), 0..200)) {
        let _ = receive(&bytes);
        let _ = receive(&[&b"{\"kiln_migration\":1}\n"[..], &bytes].concat());
    }
}
