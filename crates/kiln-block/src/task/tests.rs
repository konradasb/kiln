//! Tests of results of the storage that a device receives at an unusual time.
//!
//! The test calls the task of the queue in place of a worker. A file of the disk fails while its
//! descriptor refers to a pipe, which the host can neither write at a position nor sync.

use std::io::{ErrorKind, pipe};
use std::mem::ManuallyDrop;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd};

use kiln_image::ImageAccess;
use kiln_overlay::{Overlay, Step, StepOutcome};
use kiln_virtio::SessionOrigin;

use super::*;
use crate::overlaid::Next;
use crate::request::{Demand, Request};
use crate::ring::Submission;
use crate::tests::overlays::write;
use crate::tests::{DATA, DONE, FAILED, FLUSH, Guest, Image, ask};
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
        let storage = guest.device.storage();
        let overlay = storage.disk.overlay();
        let overlaid = overlay.map(|file| Overlaid::for_queues(file, 1, &[]).unwrap());
        let resources = QueueResources {
            overlaid: overlaid.and_then(|mut queues| queues.pop()),
            claims: None,
            formatted: None,
            fetching: None,
            counters: Arc::default(),
        };
        let session = Session {
            origin: SessionOrigin::NewDriver,
            features: FEATURE_FLUSH,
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
        Self {
            guest,
            task: task.unwrap(),
        }
    }

    /// Takes a flush of the driver.
    fn flush(&mut self) -> Request {
        self.guest
            .write(DATA, &[FLUSH.to_le_bytes(), [0; 4]].concat());
        self.guest.ask(0, &[(DATA, 16)], &[(DATA + 0xfff, 1)]);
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
        steered.push(Work::Request(flush));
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
        let flush = steered.flush();
        let Steered { guest, task } = &mut steered;
        let (queue, disk) = (&mut task.queue, &task.storage.disk);
        let ended = queue.end_request(flush, Err(kind.into()), disk, Timing::Delayed);
        ended.unwrap();
        assert_eq!(queue.ring.is_idle(), !is_repeated, "{kind}");
        queue.answer_completed(disk, Timing::Delayed).unwrap();
        queue.active.publish().unwrap();
        assert_eq!(guest.answers(0, 1).len(), 1);
        let expected = if is_repeated { DONE } else { FAILED };
        assert_eq!(guest.read(DATA + 0xfff, 1), [expected]);
    }
    drop(steered.end());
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
