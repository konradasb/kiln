//! Tests of results of the storage that a device receives at an unusual time.
//!
//! The test calls the task of the queue in place of a worker. A file of the disk fails while its
//! descriptor refers to a pipe, which the host can neither write at a position nor sync.

use std::io::{ErrorKind, pipe};
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd};

use kiln_event::Event;
use kiln_image::ImageAccess;
use kiln_overlay::{Overlay, Step, StepOutcome};
use kiln_virtio::{Device, SessionOrigin};

use super::*;
use crate::disk_writer::WrittenTo;
use crate::overlaid::Next;
use crate::request::{Demand, Request};
use crate::ring::Submission;
use crate::tests::overlays::write;
use crate::tests::{DATA, DONE, FAILED, FLUSH, Guest, Image, WRITE, ask};
use crate::{IoMethod, Worker};

/// A guest whose device is stopped, and the task that serves its queue instead.
struct Steered {
    guest: Guest,
    task: BlockTask,
}

impl Steered {
    /// Stops the device of a guest, and creates the task for its next session.
    fn new(guest: Guest) -> Self {
        let queues = guest.stop();
        let task = create_task(&guest, (0, &[]), queues, FEATURE_FLUSH);
        Self { guest, task }
    }

    /// Takes a flush of the driver.
    fn flush(&mut self) -> Request {
        self.request(FLUSH, 0)
    }

    /// Takes a request of the driver with data of this size.
    fn request(&mut self, kind: u32, size: u64) -> Request {
        self.guest
            .write(DATA, &[kind.to_le_bytes(), [0; 4]].concat());
        let readable = [(DATA, 16), (DATA + 0x1000, size)];
        self.guest.ask(0, &readable, &[(DATA + 0xfff, 1)]);
        let queue = &mut self.task.queue.active.queue;
        let chain = queue.pop().unwrap().unwrap();
        match Demand::new(queue.memory(), chain, &self.task.storage.disk, false).unwrap() {
            Demand::Submit(request) => request,
            Demand::Answer(answer) => panic!("{answer:?}"),
        }
    }

    /// Submits work to the kernel.
    fn push(&mut self, work: Work) {
        assert!(self.task.queue.ring.push(work).unwrap().is_ok());
    }

    /// Discards the work in flight, on storage that fails or not.
    fn discard(&mut self, is_failing: bool) {
        let storage = Arc::clone(&self.task.storage);
        let written = match storage.disk.overlay() {
            Some(overlay) => overlay.as_fd(),
            None => storage.disk.served_files().next().unwrap(),
        };
        let failing = is_failing.then(|| FailingFile::new(written));
        while !self.task.queue.ring.is_idle() {
            self.task.discard();
        }
        drop(failing);
    }

    /// Returns the guest to its device. Its driver has reset the device.
    fn end(self) -> Guest {
        let Self { guest, task } = self;
        guest.resume(task.finish());
        guest
    }
}

/// Returns the task for the queue at this position. No worker runs it.
fn create_task(
    guest: &Guest,
    (index, wakeups): (usize, &[Arc<Event>]),
    queues: Vec<ActiveQueue>,
    features: u64,
) -> BlockTask {
    let storage = guest.device.storage();
    let overlay = storage.disk.overlay();
    let overlaid = overlay.map(|file| Overlaid::for_queues(file, 1, &[]).unwrap());
    let resources = QueueResources {
        overlaid: overlaid.and_then(|mut queues| queues.pop()),
        flushes: JointFlushes::new(Arc::clone(&storage.flushes), index, wakeups),
        claims: None,
        formatted: None,
        fetching: None,
        counters: Arc::default(),
    };
    let session = Session {
        origin: SessionOrigin::NewDriver,
        features,
        queues,
        signal: Arc::clone(&guest.signal),
    };
    let limits = RateLimits::default();
    let mut task = None;
    let refused = Worker::start("test").unwrap().prepare(|sources| {
        let created = BlockTask::new(session, storage, resources, limits, sources)?;
        task = Some(created);
        // The worker must not run the task.
        Err::<BlockTask, _>(ErrorKind::Other.into())
    });
    assert!(refused.is_err());
    task.unwrap()
}

/// A file that fails until the drop of this value.
struct FailingFile {
    /// The descriptor of the file, which does not belong to this value.
    descriptor: ManuallyDrop<OwnedFd>,
    /// The file.
    file: OwnedFd,
}

impl FailingFile {
    #[expect(unsafe_code, reason = "replaces a descriptor of another owner")]
    fn new(file: BorrowedFd<'_>) -> Self {
        let kept = file.try_clone_to_owned().unwrap();
        // SAFETY: the owner of the descriptor exists until the end of the test, and only its file
        // changes, as with `dup2`. The descriptor is never closed here.
        let descriptor = unsafe { OwnedFd::from_raw_fd(file.as_raw_fd()) };
        let mut failing = Self {
            descriptor: ManuallyDrop::new(descriptor),
            file: kept,
        };
        let (reader, _) = pipe().unwrap();
        rustix::io::dup2(&reader, &mut failing.descriptor).unwrap();
        failing
    }
}

impl Drop for FailingFile {
    fn drop(&mut self) {
        rustix::io::dup2(&self.file, &mut self.descriptor).unwrap();
    }
}

/// A guest with two queues, and the tasks that serve them.
struct TwoQueues {
    guest: Guest,
    tasks: Vec<BlockTask>,
    wakeups: Vec<Arc<Event>>,
}

impl TwoQueues {
    /// Creates the tasks for a raw disk.
    fn new(features: u64) -> Self {
        let image = Image::with_method(IoMethod::Synchronous);
        let guest = image.start_queues(2, features);
        let mut queues = guest.stop();
        queues.sort_by_key(|queue| queue.index);
        let wakeups = [(); 2].map(|()| Arc::new(Event::new().unwrap()));
        let tasks = (0..).zip(queues).map(|(index, queue)| {
            let position = (index, &wakeups[..]);
            create_task(&guest, position, vec![queue], features)
        });
        Self {
            tasks: tasks.collect(),
            guest,
            wakeups: wakeups.to_vec(),
        }
    }

    /// Submits a request in a queue, without waiting for it.
    fn submit(&mut self, queue: usize, kind: u32) {
        let address = DATA + 0x2000 * u64::try_from(queue).unwrap();
        self.guest.write(
            address,
            &[kind.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat(),
        );
        self.guest.write(address + 0xfff, &[0xff]);
        let data = (address + 0x1000, if kind == WRITE { 512 } else { 0 });
        self.guest
            .ask(queue, &[(address, 16), data], &[(address + 0xfff, 1)]);
    }

    /// Takes the requests of a queue and submits them, without processing their results.
    fn take_requests(&mut self, queue: usize) {
        let BlockTask {
            queue,
            storage,
            limits,
            is_write_through,
            ..
        } = &mut self.tasks[queue];
        let taken = queue.begin_requests(&storage.disk, *is_write_through, limits);
        taken.unwrap();
        queue.proceed_with_flushes(&storage.disk).unwrap();
        assert!(!queue.ring.is_idle());
    }

    /// Runs the task of a queue until it waits.
    fn proceed(&mut self, queue: usize) {
        while self.tasks[queue].run(Wakeup::Continue) != Progress::Waiting {}
    }

    /// Runs the task of a queue until it waits, and returns the status of its request.
    fn run(&mut self, queue: usize) -> u8 {
        self.proceed(queue);
        assert_eq!(self.guest.answers(queue, 1).len(), 1);
        let address = DATA + 0x2000 * u64::try_from(queue).unwrap();
        self.guest.read(address + 0xfff, 1)[0]
    }

    /// Runs the task of a queue on storage that loses data, and returns the status of its request.
    fn run_on_failing_storage(&mut self, queue: usize) -> u8 {
        let storage = self.guest.device.storage();
        let _failing = FailingFile::new(storage.disk.served_files().next().unwrap());
        self.run(queue)
    }
}

/// Linux reports lost data to one of several syncs. The driver learns from each of the flushes
/// whether its earlier writes are durable.
#[test]
fn all_flushes_in_flight_report_lost_data() {
    let mut disk = TwoQueues::new(FEATURE_FLUSH);
    disk.submit(0, FLUSH);
    disk.submit(1, FLUSH);
    assert_eq!(disk.run_on_failing_storage(0), FAILED);
    // The task of the other queue may not know of its flush yet.
    assert!(disk.wakeups[1].take());
    assert_eq!(disk.run(1), FAILED);
    // The driver has submitted the next flushes after it has learned of the failure.
    for queue in [0, 1] {
        disk.submit(queue, FLUSH);
        assert_eq!(disk.run(queue), DONE);
    }
    // A snapshot or a stop does not count as successful.
    disk.guest.device.check_flushes().unwrap_err();
    disk.guest.device.disk_writer().write(|| true).unwrap_err();
}

#[test]
fn a_flush_during_a_sync_waits_for_the_next_one() {
    for (is_failing, expected) in [(false, DONE), (true, FAILED)] {
        let mut disk = TwoQueues::new(FEATURE_FLUSH);
        disk.submit(0, FLUSH);
        disk.take_requests(0);
        disk.submit(1, FLUSH);
        disk.proceed(1);
        assert!(!disk.tasks[1].is_idle());
        let first = if is_failing {
            disk.run_on_failing_storage(0)
        } else {
            disk.run(0)
        };
        assert_eq!(first, expected);
        // The success of the first sync does not prove that later writes are durable.
        assert!(!disk.tasks[1].is_idle());
        assert_eq!(disk.run(1), expected);
        assert!(disk.tasks.iter().all(BlockTask::is_idle));
    }
}

#[test]
fn the_other_queues_continue_without_a_broken_queue() {
    for (is_failing, expected) in [(false, DONE), (true, FAILED)] {
        let mut disk = TwoQueues::new(FEATURE_FLUSH);
        disk.submit(0, FLUSH);
        disk.take_requests(0);
        disk.submit(1, FLUSH);
        disk.proceed(1);
        disk.tasks[0].phase = Phase::Broken;
        let storage = disk.guest.device.storage();
        let base = storage.disk.served_files().next().unwrap();
        let failing = is_failing.then(|| FailingFile::new(base));
        disk.proceed(0);
        drop(failing);
        assert!(disk.tasks[0].is_idle());
        // The driver has no response from the broken queue, so all later flushes fail too.
        for _ in 0..2 {
            assert_eq!(disk.run(1), expected);
            disk.submit(1, FLUSH);
        }
    }
}

/// The driver may have submitted a flush before the failure that the device did not take before it
/// stopped.
#[test]
fn a_failure_outlives_the_session() {
    for (origin, expected) in [
        (SessionOrigin::Resumed, FAILED),
        (SessionOrigin::NewDriver, DONE),
    ] {
        let mut disk = TwoQueues::new(FEATURE_FLUSH);
        disk.submit(0, FLUSH);
        disk.submit(1, FLUSH);
        assert_eq!(disk.run_on_failing_storage(0), FAILED);
        let TwoQueues {
            mut guest, tasks, ..
        } = disk;
        let queues = tasks.into_iter().flat_map(Task::finish).collect();
        let session = Session {
            origin,
            features: FEATURE_FLUSH,
            queues,
            signal: Arc::clone(&guest.signal),
        };
        guest.device.start(session).unwrap();
        assert_eq!(guest.answers(1, 1).len(), 1);
        assert_eq!(guest.read(DATA + 0x2fff, 1), [expected]);
    }
}

/// The write of the other queue may have consumed the error of this write.
#[test]
fn all_durable_writes_in_flight_report_lost_data() {
    let mut disk = TwoQueues::new(0);
    disk.submit(0, FLUSH);
    disk.submit(1, WRITE);
    assert_eq!(disk.run_on_failing_storage(0), FAILED);
    assert_eq!(disk.run(1), FAILED);
    disk.submit(1, WRITE);
    assert_eq!(disk.run(1), DONE);

    // The kernel still executes the other write, and the queue is empty.
    disk.submit(1, WRITE);
    disk.take_requests(1);
    disk.submit(0, FLUSH);
    assert_eq!(disk.run_on_failing_storage(0), FAILED);
    disk.take_requests(1);
    assert_eq!(disk.run(1), FAILED);
}

/// The host does not report the error again, so the next session would not learn of it.
#[test]
fn a_broken_queue_records_the_failed_sync_of_its_commit() {
    for is_failing in [false, true] {
        let image = Image::with_method(IoMethod::Synchronous);
        let mut guest = image.start_overlaid(FEATURE_FLUSH);
        write(&mut guest, 1, 0xaa);
        let mut steered = Steered::new(guest);
        let flush = steered.flush();
        let overlaid = steered.task.queue.overlaid.as_mut().unwrap();
        assert!(overlaid.wait(flush).is_none());
        let Next::Step(step) = overlaid.next() else {
            panic!("the commit has no step");
        };
        steered.push(Work::Step(step));
        steered.discard(is_failing);
        let mut guest = steered.end();
        let expected = if is_failing { FAILED } else { DONE };
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0).0, expected);
        assert_eq!(guest.device.check_syncs().is_err(), is_failing);
    }
}

#[test]
fn a_broken_queue_records_the_result_of_an_earlier_sync() {
    for is_failing in [false, true] {
        let image = Image::with_method(IoMethod::Synchronous);
        let guest = image.start_overlaid(FEATURE_FLUSH);
        let queues = guest.stop();
        let storage = guest.device.storage();
        let overlay = storage.disk.overlay().unwrap();
        overlay.put_back(overlay.take().unwrap(), true);
        guest.resume(queues);
        let mut steered = Steered::new(guest);
        steered.push(Work::EarlierSync);
        steered.discard(is_failing);
        // Without the result, no commit would begin in the next session.
        let mut guest = steered.end();
        assert!(!overlay.has_earlier_sync());
        let expected = if is_failing { FAILED } else { DONE };
        assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0).0, expected);
    }
}

#[test]
fn a_broken_queue_of_a_raw_disk_records_a_failed_flush() {
    for is_failing in [false, true] {
        let image = Image::with_method(IoMethod::Synchronous);
        let mut steered = Steered::new(image.start(ImageAccess::ReadWrite, FEATURE_FLUSH));
        let flush = steered.flush();
        let flushes = &mut steered.task.queue.flushes;
        assert!(flushes.wait(flush).is_none());
        assert!(flushes.begin_sync());
        steered.push(Work::Flush);
        steered.discard(is_failing);
        let mut guest = steered.end();
        let expected = if is_failing { FAILED } else { DONE };
        for _ in 0..2 {
            assert_eq!(ask(&mut guest, FLUSH, 0, 0, 0).0, expected);
        }
    }
}

#[test]
fn a_request_is_repeated_after_a_temporary_error() {
    let image = Image::with_method(IoMethod::Synchronous);
    let mut steered = Steered::new(image.start(ImageAccess::ReadWrite, FEATURE_FLUSH));
    for (kind, is_repeated) in [
        (ErrorKind::Interrupted, true),
        (ErrorKind::WouldBlock, true),
        (ErrorKind::Other, false),
    ] {
        for is_flush in [true, false] {
            let request = if is_flush {
                steered.flush()
            } else {
                steered.request(WRITE, 512)
            };
            let Steered { guest, task } = &mut steered;
            let (queue, disk) = (&mut task.queue, &task.storage.disk);
            let error = Err(kind.into());
            if is_flush {
                assert!(queue.flushes.wait(request).is_none());
                assert!(queue.flushes.begin_sync());
                queue.end_flush(error, disk).unwrap();
            } else {
                let ended = queue.end_request(request, error, disk, Timing::Delayed);
                ended.unwrap();
            }
            assert_eq!(queue.ring.is_idle(), !is_repeated, "{kind}");
            queue.answer_completed(disk, Timing::Delayed).unwrap();
            queue.proceed_with_flushes(disk).unwrap();
            queue.active.publish().unwrap();
            assert_eq!(guest.answers(0, 1).len(), 1);
            let expected = if is_repeated { DONE } else { FAILED };
            assert_eq!(guest.read(DATA + 0xfff, 1), [expected]);
        }
    }
    drop(steered.end());
}

/// Another sync could not show whether the sync by the VMM has consumed an error, and would only
/// add to the load of the storage.
#[test]
fn a_flush_waits_for_the_end_of_a_sync_by_the_vmm_without_another_one() {
    for (is_lost, expected) in [(false, DONE), (true, FAILED)] {
        let image = Image::with_method(IoMethod::Synchronous);
        let guest = image.start_passed(FEATURE_FLUSH);
        let wakeups = guest.device.commit_wakeups.clone();
        let queues = guest.stop();
        let task = create_task(&guest, (0, &wakeups), queues, FEATURE_FLUSH);
        let mut steered = Steered { guest, task };
        let flush = steered.flush();
        assert!(steered.task.queue.flushes.wait(flush).is_none());
        let writer = steered.guest.device.disk_writer();
        let WrittenTo::Disk(file) = &writer.0 else {
            panic!("the disk has an overlay");
        };
        let mut progress = Vec::new();
        let synced = file.sync_with(|_| {
            progress.extend((0..3).map(|_| steered.task.run(Wakeup::Continue)));
            if is_lost {
                return Err(ErrorKind::Other.into());
            }
            Ok(())
        });
        assert_eq!(synced.is_err(), is_lost);
        assert_eq!(progress.last(), Some(&Progress::Waiting), "{progress:?}");
        assert!(steered.task.queue.ring.is_idle() && !steered.task.is_idle());
        assert!(wakeups[0].take());
        while steered.task.run(Wakeup::Continue) != Progress::Waiting {}
        assert!(steered.task.is_idle());
        assert_eq!(steered.guest.answers(0, 1).len(), 1);
        assert_eq!(steered.guest.read(DATA + 0xfff, 1), [expected]);
        drop(steered.end());
    }
}

/// A stop of the device waits for everything else, which uses guest memory or a page of the map.
#[test]
fn only_a_sync_of_a_commit_may_outlive_its_session() {
    let image = Image::with_method(IoMethod::Synchronous);
    let mut guest = image.start_overlaid(FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    let mut steered = Steered::new(guest);
    let flush = Work::Request(steered.flush());
    assert!(!flush.may_outlive_session());
    assert!(Work::EarlierSync.may_outlive_session());
    let storage = Arc::clone(&steered.task.storage);
    let steps = storage.disk.overlay().unwrap().with_state(|overlay| {
        overlay.begin_commit().unwrap();
        let sync = overlay.next_step().unwrap();
        overlay.end_step(StepOutcome::Done);
        let page = overlay.next_step().unwrap();
        overlay.end_step(StepOutcome::Done);
        [sync, page]
    });
    let [sync, page] = steps.unwrap();
    assert!(matches!(
        (&sync, &page),
        (Step::Sync, Step::WritePage { .. })
    ));
    assert!(Work::Step(sync).may_outlive_session());
    assert!(!Work::Step(page).may_outlive_session());
    storage
        .disk
        .overlay()
        .unwrap()
        .with_state(Overlay::abandon_commit)
        .unwrap();
    drop(flush);
    drop(steered.end());
}
