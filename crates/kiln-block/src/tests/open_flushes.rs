//! Tests of flushes that are open when the device stops, and that the next session repeats.

use std::mem;

use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_overlay::{Step, StepOutcome, WhenNew};
use kiln_virtio::{ActiveQueue, Buffer, Driver, Queue};

use super::forks::{begin_flush, content_with, flushed, settler_of};
use super::overlays::{read_all, write};
use super::*;
use crate::overlaid::Next;
use crate::overlay_file::OverlayFile;
use crate::request::{Demand, Request, Status};
use crate::settling::settling;

/// The time for a stop that does not wait for the storage.
const SHORT: Duration = Duration::from_secs(1);

/// Starts a disk whose guest waits for a flush, which waits for the returned settler. The device is
/// at rest, and its overlay contains sector 2.
fn stop_with_open_flush(image: &Image) -> (Guest, Settler, Vec<ActiveQueue>) {
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let new = image.create_overlay("parent");
    let settler = settler_of(guest.device.freeze_overlay(new).unwrap());
    guest.resume(queues);
    begin_flush(&mut guest);
    // The write is complete before the flush, although its chain is later in the queue.
    write(&mut guest, 2, 0xbb);

    let started = Instant::now();
    let queues = guest.stop();
    assert!(started.elapsed() < SHORT, "{:?}", started.elapsed());
    // The position of the queue is before the flush, which the driver still waits for.
    assert_eq!(queues[0].queue.state().unwrap().position, 2);
    assert_eq!(flushed(&guest), 0xff);
    (guest, settler, queues)
}

#[test]
fn a_waiting_flush_does_not_delay_a_stop() {
    let image = Image::new();
    let (mut guest, settler, queues) = stop_with_open_flush(&image);
    guest.resume(queues);
    write(&mut guest, 3, 0xcc);
    assert_eq!(flushed(&guest), 0xff);
    settler.run(WhenFull::Fail).unwrap();
    assert_eq!(guest.answers(0, 1)[0].1, 1);
    assert_eq!(flushed(&guest), DONE);
    assert_eq!(guest.device.activity().flushes, 1);
    assert!(read_all(&mut guest) == content_with(&[(1, 0xaa), (2, 0xbb), (3, 0xcc)]));
}

#[test]
fn a_disk_writer_stops_early_while_the_layer_below_is_not_durable() {
    let image = Image::new();
    let (guest, settler, queues) = stop_with_open_flush(&image);
    let writer = guest.device.disk_writer();
    writer.write(|| false).unwrap();
    assert!(writer.has_changes());
    settler.run(WhenFull::Fail).unwrap();
    writer.write(|| true).unwrap();
    assert!(!writer.has_changes());
    guest.resume(queues);
}

/// Forks a disk with an open flush. The guest continues in the parent, or in the child. Returns the
/// guest and both settlers.
fn fork_with_open_flush(image: &Image, is_child: bool) -> (Guest, [Settler; 2]) {
    let (mut guest, first, queues) = stop_with_open_flush(image);
    let new = image.create_overlay("second");
    let second = settler_of(guest.device.freeze_overlay(new).unwrap());
    if is_child {
        let child = image.create_overlay("child");
        let disk = guest.device.share_disk(Some(child)).unwrap();
        let worker = Arc::new(Worker::start("test").unwrap());
        let limits = RateLimits::default();
        let child = Block::new(vec![worker], disk, IoMethod::IoUring, rings(), limits);
        drop(mem::replace(&mut guest.device, child.unwrap()));
    }
    guest.resume(queues);
    (guest, [first, second])
}

#[test]
fn parent_and_child_repeat_an_open_flush() {
    for is_child in [false, true] {
        let image = Image::new();
        let (mut guest, [first, second]) = fork_with_open_flush(&image, is_child);
        assert!(read_all(&mut guest) == content_with(&[(1, 0xaa), (2, 0xbb)]));
        first.run(WhenFull::Fail).unwrap();
        assert_eq!(flushed(&guest), 0xff);
        second.run(WhenFull::Fail).unwrap();
        assert_eq!(guest.answers(0, 1)[0].1, 1);
        assert_eq!(flushed(&guest), DONE);
    }
}

#[test]
fn an_open_flush_fails_after_a_fork_if_the_layer_cannot_become_durable() {
    for is_child in [false, true] {
        let image = Image::new();
        let (mut guest, [first, second]) = fork_with_open_flush(&image, is_child);
        drop(first);
        second.run(WhenFull::Fail).unwrap_err();
        assert_eq!(guest.answers(0, 1)[0].1, 0);
        assert_eq!(flushed(&guest), FAILED);
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (FAILED, 0));
    }
}

/// Stops a guest while the kernel executes the sync of a flush. Returns nothing if the file system
/// of the test is in memory, and has no such sync.
#[cfg(target_os = "linux")]
fn stop_during_sync(guest: &mut Guest) -> Option<Vec<ActiveQueue>> {
    if !guest.device.storage().disk.has_storage_for_writes() {
        return None;
    }
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        write(guest, 5, 0xee);
        begin_flush(guest);
        // The task needs a moment to submit the sync.
        thread::sleep(Duration::from_micros(50));
        let queues = guest.stop();
        if guest.device.storage().disk.overlay()?.has_earlier_sync() {
            assert_eq!(flushed(guest), 0xff);
            return Some(queues);
        }
        guest.resume(queues);
        guest.answers(0, 1);
        assert_eq!(flushed(guest), DONE);
    }
    panic!("no stop was during a sync");
}

#[cfg(target_os = "linux")]
#[test]
fn a_sync_in_flight_does_not_delay_a_stop() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    let Some(mut queues) = stop_during_sync(&mut guest) else {
        return;
    };
    // The next sessions can also end before the sync.
    for _ in 0..3 {
        guest.resume(queues);
        queues = guest.stop();
    }
    guest.resume(queues);
    guest.answers(0, 1);
    assert_eq!(flushed(&guest), DONE);
    assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0), (DONE, 1));

    // A snapshot of the files is complete without the result of the sync.
    let queues = stop_during_sync(&mut guest).unwrap();
    guest.device.disk_writer().write(|| true).unwrap();
    assert!(!guest.device.disk_writer().has_changes());
    guest.resume(queues);
    guest.answers(0, 1);
    assert_eq!(flushed(&guest), DONE);

    // So is a layer.
    let queues = stop_during_sync(&mut guest).unwrap();
    let new = image.create_overlay("parent");
    let settler = settler_of(guest.device.freeze_overlay(new).unwrap());
    guest.resume(queues);
    settler.run(WhenFull::Fail).unwrap();
    guest.answers(0, 1);
    assert_eq!(flushed(&guest), DONE);
}

#[cfg(target_os = "linux")]
#[test]
fn a_merged_layer_is_used_after_the_end_of_a_sync() {
    let image = Image::new();
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let queues = guest.stop();
    let new = image.create_overlay("parent");
    let settler = settler_of(guest.device.freeze_overlay(new).unwrap());
    guest.resume(queues);
    settler.run(WhenFull::Fail).unwrap();
    let merged = image.new_overlay("merged");
    merge_layers(&[image.overlay()], &merged, || true).unwrap();
    let Some(queues) = stop_during_sync(&mut guest) else {
        return;
    };
    let file = File::open(&merged).unwrap();
    guest.device.use_merged_layer(1, file).unwrap();
    let disk = guest.device.storage();
    assert!(!disk.disk.overlay().unwrap().has_earlier_sync());
    drop(disk);
    guest.resume(queues);
    guest.answers(0, 1);
    assert_eq!(flushed(&guest), DONE);
    assert!(read_all(&mut guest) == content_with(&[(1, 0xaa), (5, 0xee)]));
}

/// A disk with an overlay, whose task is replaced by the test.
struct OverlaidDisk {
    disk: Disk,
    driver: Driver,
    queue: Queue,
}

impl OverlaidDisk {
    fn new(image: &Image) -> Self {
        let ram = RamRange {
            start: GuestAddress::new(0),
            size: ByteSize::from_mib(1),
        };
        let memory = GuestMemory::new(&[ram], Backing::Memfd).unwrap();
        let driver = Driver::new(&memory, GuestAddress::new(0x1000), 8);
        let queue = Queue::new(memory, &driver.queue_state(false)).unwrap();
        let base = image.open(ImageAccess::ReadOnly).unwrap();
        let disk = base.with_overlay(&image.overlay(), &[], WhenNew::Create);
        Self {
            disk: disk.unwrap(),
            driver,
            queue,
        }
    }

    fn overlay(&self) -> &OverlayFile {
        self.disk.overlay().unwrap()
    }

    /// Begins a session with one queue.
    fn begin(&self) -> Overlaid {
        let queues = Overlaid::for_queues(self.overlay(), 1, &[]).unwrap();
        queues.into_iter().next().unwrap()
    }

    /// Returns a flush of the driver.
    fn flush(&mut self) -> Request {
        const HEADER: GuestAddress = GuestAddress::new(0x8000);
        let memory = self.queue.memory().clone();
        memory.write(HEADER, &[FLUSH, 0, 0, 0]).unwrap();
        let buffer = |address, size| Buffer {
            address,
            size: ByteSize::from_bytes(size),
        };
        let status = GuestAddress::new(0x9000);
        let added = self.driver.add(&[buffer(HEADER, 16)], &[buffer(status, 1)]);
        added.unwrap();
        let chain = self.queue.pop().unwrap().unwrap();
        match Demand::new(&memory, chain, &self.disk, false).unwrap() {
            Demand::Submit(request) => request,
            Demand::Answer(answer) => panic!("{answer:?}"),
        }
    }

    /// Ends a session during the first sync of a commit for `request`.
    fn end_during_sync(&self, mut session: Overlaid, request: Request) -> Vec<Request> {
        assert!(session.wait(request).is_none());
        assert!(matches!(session.next(), Next::Step(_)));
        let open = session.withdraw(true);
        assert!(matches!(session.next_ended(), Next::Nothing));
        session.put_back(self.overlay());
        assert!(self.overlay().has_earlier_sync());
        open
    }
}

/// Returns the status of the next requests that a session completes.
fn ended(session: &mut Overlaid) -> Status {
    match session.next() {
        Next::Answer(requests, status) => {
            assert_eq!(requests.len(), 1);
            status
        }
        Next::Step(step) => panic!("unexpected {step:?}"),
        Next::Nothing => panic!("nothing has ended"),
    }
}

#[test]
fn the_failure_of_an_earlier_sync_reaches_the_next_session() {
    let image = Image::new();
    let mut disk = OverlaidDisk::new(&image);
    let flush = disk.flush();
    let mut open = disk.end_during_sync(disk.begin(), flush);
    assert_eq!(open.len(), 1);

    let mut session = disk.begin();
    assert!(session.wait(open.remove(0)).is_none());
    // A new sync could succeed, because the earlier one has consumed the error.
    assert!(matches!(session.next(), Next::Nothing));
    session.end_earlier_sync(false);
    assert_eq!(ended(&mut session), Status::Failed);
    // As after any failed sync, no later flush succeeds, not even in another session.
    assert!(session.wait(disk.flush()).is_none());
    assert_eq!(ended(&mut session), Status::Failed);
    session.put_back(disk.overlay());
    assert!(!disk.overlay().has_earlier_sync());
    let mut session = disk.begin();
    assert!(session.wait(disk.flush()).is_none());
    assert_eq!(ended(&mut session), Status::Failed);
}

#[test]
fn a_flush_is_repeated_after_the_end_of_an_earlier_sync() {
    let image = Image::new();
    let mut disk = OverlaidDisk::new(&image);
    let flush = disk.flush();
    let mut open = disk.end_during_sync(disk.begin(), flush);

    // A session that does not receive the result passes the sync on.
    let mut session = disk.begin();
    assert!(session.wait(open.remove(0)).is_none());
    assert!(matches!(session.next(), Next::Nothing));
    let mut open = session.withdraw(true);
    session.put_back(disk.overlay());
    assert!(disk.overlay().has_earlier_sync());

    let mut session = disk.begin();
    assert!(session.wait(open.remove(0)).is_none());
    session.end_earlier_sync(true);
    // The result of the earlier sync is not that of the flush: writes may have ended since then.
    assert!(matches!(session.next(), Next::Step(Step::Sync)));
    session.end_step(StepOutcome::Done);
    assert_eq!(ended(&mut session), Status::Done);
    session.put_back(disk.overlay());
}

/// The flushes of the other queues would otherwise wait forever.
#[test]
fn another_queue_takes_over_the_commit_of_a_broken_one() {
    let image = Image::new();
    let mut disk = OverlaidDisk::new(&image);
    let [broken, whole] = [disk.flush(), disk.flush()];
    let queues = Overlaid::for_queues(disk.overlay(), 2, &[]).unwrap();
    let [mut first, mut second] = queues.try_into().ok().unwrap();
    assert!(first.is_idle() && second.is_idle());
    assert!(first.wait(broken).is_none());
    assert!(second.wait(whole).is_none());
    assert!(!first.is_idle() && !second.is_idle());
    assert!(matches!(first.next(), Next::Step(Step::Sync)));
    assert!(matches!(second.next(), Next::Nothing));

    first.give_up();
    assert!(first.is_idle() && !second.is_idle());
    assert!(matches!(second.next(), Next::Step(Step::Sync)));
    // The end of a queue without a commit does not affect the commit of another one.
    first.give_up();
    assert!(matches!(first.next(), Next::Nothing));
    second.end_step(StepOutcome::Done);
    assert_eq!(ended(&mut second), Status::Done);
    assert!(second.is_idle());
}

#[test]
fn a_disk_with_a_failed_earlier_sync_has_no_durable_layer_and_no_snapshot() {
    let image = Image::new();
    for is_done in [true, false] {
        let _ = fs::remove_file(image.overlay());
        let mut disk = OverlaidDisk::new(&image);
        let flush = disk.flush();
        drop(disk.end_during_sync(disk.begin(), flush));
        disk.overlay().end_earlier_sync(is_done);
        assert!(!disk.overlay().has_earlier_sync());
        // The snapshot would otherwise lack writes of the guest without an error.
        let copy = disk
            .overlay()
            .copy(Vec::new(), 0, SnapshotBasis::ListedLayers);
        assert_eq!(copy.is_ok(), is_done);
        drop(copy);
        let (sender, below) = settling().unwrap();
        let settler = disk.overlay().freeze(sender).unwrap();
        assert_eq!(settler.run(WhenFull::Fail).is_ok(), is_done);
        assert_eq!(below.wait(|| true).is_ok(), is_done);
    }
}
