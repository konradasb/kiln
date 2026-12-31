//! Tests of devices with several tasks, one of which has a request in flight.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use kiln_event::Event;
use kiln_event_loop::{Progress, Source, Token, Wakeup};

use super::*;
use crate::{Device, DeviceUnderTest, SessionOrigin};

/// The time limit for a result.
const DEADLINE: Duration = Duration::from_secs(10);

/// The time after which no result is expected any more.
const A_WHILE: Duration = Duration::from_millis(20);

/// Any place in the memory of the guest for a request.
const BUFFER: (u64, u64) = (0x10_0000, 1);

/// A device with a task for each of its two queues.
#[derive(Debug)]
struct TwoTasks {
    /// Runs the tasks, each in its own worker.
    runner: SessionRunner,
    /// Whether each queue has a request in flight.
    in_flight: [Arc<AtomicBool>; 2],
    /// The queue whose task cannot be created.
    unavailable: Option<usize>,
}

/// The task of one queue.
struct OneQueue {
    /// The queue.
    active: ActiveQueue,
    /// Whether a request is in flight.
    in_flight: Arc<AtomicBool>,
    /// The notifications of the queue.
    _notifications: Source<Arc<Event>>,
}

impl Task for OneQueue {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        Progress::with(self.active.serve(8, |_, _| Ok(0)).unwrap())
    }

    fn is_idle(&self) -> bool {
        !self.in_flight.load(Ordering::Relaxed)
    }

    fn finish(self) -> Vec<ActiveQueue> {
        vec![self.active]
    }
}

impl Device for TwoTasks {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Entropy
    }

    fn features(&self) -> u64 {
        0
    }

    fn queue_sizes(&self) -> &[u16] {
        &[8, 8]
    }

    fn read_configuration(&self, _offset: u64, _data: &mut [u8]) {}

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) {
        self.runner.start_each(session, |session, sources| {
            let active = session.queues.into_iter().next().unwrap();
            if self.unavailable == Some(active.index) {
                return Err(io::ErrorKind::OutOfMemory.into());
            }
            let notifications = Arc::clone(&active.notifications);
            Ok(OneQueue {
                in_flight: Arc::clone(&self.in_flight[active.index]),
                _notifications: sources.add_event(notifications, Token(0))?,
                active,
            })
        });
    }
}

/// Starts the device in new workers.
fn started(unavailable: Option<usize>) -> DeviceUnderTest<TwoTasks> {
    let workers = [(); 2].map(|()| Arc::new(Worker::start("test").unwrap()));
    started_in(workers.to_vec(), unavailable)
}

/// Starts the device in these workers.
fn started_in(workers: Vec<Arc<Worker>>, unavailable: Option<usize>) -> DeviceUnderTest<TwoTasks> {
    let device = TwoTasks {
        runner: SessionRunner::with_workers(workers),
        in_flight: Default::default(),
        unavailable,
    };
    DeviceUnderTest::start(device, 0)
}

/// Changes whether a queue has a request in flight, and lets its task notice this.
fn set_in_flight(device: &DeviceUnderTest<TwoTasks>, queue: usize, is_in_flight: bool) {
    device.device.in_flight[queue].store(is_in_flight, Ordering::Relaxed);
    device.notify(queue);
}

/// Checks that both tasks serve their queues.
fn check_service(device: &mut DeviceUnderTest<TwoTasks>) {
    for queue in 0..2 {
        device.ask(queue, &[BUFFER], &[]);
        device.answers(queue, 1);
    }
}

/// A task that notices a change only when it runs.
struct Observer {
    /// The queues.
    queues: Vec<ActiveQueue>,
    /// The change.
    has_changed: Arc<AtomicBool>,
    /// Receives whether the change had happened, each time the task runs.
    observations: Sender<bool>,
}

impl Task for Observer {
    type Output = Vec<ActiveQueue>;

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        let has_changed = self.has_changed.load(Ordering::SeqCst);
        // The test can have ended.
        let _ = self.observations.send(has_changed);
        Progress::Waiting
    }

    fn finish(self) -> Vec<ActiveQueue> {
        self.queues
    }
}

#[test]
fn a_change_during_the_start_wakes_the_first_task() {
    let device = started(None);
    let queues = device.stop();
    let workers = [(); 2].map(|()| Arc::new(Worker::start("test").unwrap()));
    let runner = Arc::new(SessionRunner::with_workers(workers.to_vec()));
    let has_changed = Arc::new(AtomicBool::new(false));
    let (observations, observed) = mpsc::channel::<bool>();
    let session = Session {
        origin: SessionOrigin::Resumed,
        features: 0,
        queues,
        signal: Arc::clone(&device.signal),
    };
    runner.start_each(session, |session, _| {
        let index = session.queues.first().unwrap().index;
        if index == 1 {
            // The first task has already run, and the second one does not exist yet.
            assert!(!observed.recv_timeout(DEADLINE).unwrap());
            let (runner, has_changed) = (Arc::clone(&runner), Arc::clone(&has_changed));
            std::thread::spawn(move || {
                has_changed.store(true, Ordering::SeqCst);
                runner.wake();
            });
            std::thread::sleep(A_WHILE);
        }
        Ok(Observer {
            queues: session.queues,
            has_changed: Arc::clone(&has_changed),
            // Only the first task reports.
            observations: if index == 0 {
                observations.clone()
            } else {
                mpsc::channel().0
            },
        })
    });
    assert!(observed.recv_timeout(DEADLINE).unwrap());
}

#[test]
fn a_stop_can_be_cancelled_while_one_queue_has_a_request_in_flight() {
    for busy in 0..2 {
        let mut device = started(None);
        set_in_flight(&device, busy, true);
        for _ in 0..3 {
            let mut queues = device.device.stop();
            assert!(queues.wait(A_WHILE).is_none());
            device.device.cancel_stop(queues).unwrap();
            check_service(&mut device);
        }
        // The other task ends as soon as the request is complete.
        let mut queues = device.device.stop();
        assert!(queues.wait(A_WHILE).is_none());
        set_in_flight(&device, busy, false);
        assert_eq!(queues.wait(DEADLINE).unwrap().len(), 2);
    }
}

/// A task that blocks its worker, as slow storage does, until the sender is dropped.
struct Blocker(Receiver<()>);

impl Task for Blocker {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        // The time limit lets the test fail instead of hanging.
        let _ = self.0.recv_timeout(DEADLINE);
        Progress::Waiting
    }

    fn finish(self) {}
}

#[test]
fn a_cancellation_does_not_wait_for_a_blocked_worker() {
    for busy in [None, Some(0), Some(1)] {
        let worker = Arc::new(Worker::start("test").unwrap());
        let mut device = started_in(vec![Arc::clone(&worker); 2], None);
        check_service(&mut device);
        if let Some(busy) = busy {
            set_in_flight(&device, busy, true);
        }
        let (blocking, until) = mpsc::channel();
        let _blocker = worker.run(|_| Ok(Blocker(until))).unwrap();
        std::thread::sleep(A_WHILE);
        let started = Instant::now();
        let mut queues = device.device.stop();
        assert!(queues.wait(A_WHILE).is_none());
        device.device.cancel_stop(queues).unwrap();
        assert!(started.elapsed() < DEADLINE / 2);
        drop(blocking);
        check_service(&mut device);
    }
}

#[test]
fn all_queues_return_after_a_late_cancellation() {
    let mut device = started(None);
    let queues = device.device.stop();
    std::thread::sleep(A_WHILE);
    let mut queues = device.device.cancel_stop(queues).unwrap_err();
    let queues = queues.wait(DEADLINE).unwrap();
    assert_eq!(queues.len(), 2);
    device.resume(queues);
    check_service(&mut device);
}

#[test]
fn a_task_that_cannot_be_created_breaks_the_device() {
    let device = started(Some(1));
    assert!(device.signal.is_broken());
    // The other queue still returns.
    let queues = device.stop();
    assert_eq!(queues.len(), 1);
    assert_eq!(queues[0].index, 0);
}

#[test]
fn a_dropped_session_does_not_wait_for_all_tasks() {
    let workers = [(); 2].map(|()| Arc::new(Worker::start("test").unwrap()));
    let device = started_in(workers.to_vec(), None);
    set_in_flight(&device, 1, true);
    let [idle, busy] = device.device.in_flight.clone();
    drop(device);
    // The task and this test use the value.
    let end = Instant::now() + DEADLINE;
    while Arc::strong_count(&idle) > 1 {
        assert!(Instant::now() < end, "the idle task does not end");
        std::thread::yield_now();
    }
    assert_eq!(Arc::strong_count(&busy), 2);
    // The end of a worker does not wait for its requests in flight.
    drop(workers);
    assert_eq!(Arc::strong_count(&busy), 1);
}
