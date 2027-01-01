//! Tests of a worker with tasks that count.

use std::sync::mpsc::{RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use super::*;
use crate::{Progress, Wakeup};

const DEADLINE: Duration = Duration::from_secs(5);

/// A task that reports each wakeup.
struct Reporter {
    /// Its sources.
    _sources: Vec<Source<Arc<Event>>>,
    /// The channel for its reports.
    wakeups: Sender<Wakeup>,
    /// The number of runs that report more work.
    rounds: usize,
    /// The number of wakeups until it is idle.
    in_flight: usize,
    /// Whether it has been asked to stop.
    is_stopping: bool,
}

impl Task for Reporter {
    type Output = &'static str;

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        let _ = self.wakeups.send(wakeup);
        if self.is_stopping && wakeup != Wakeup::Continue {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        if self.rounds > 0 {
            self.rounds -= 1;
            Progress::More
        } else {
            Progress::Waiting
        }
    }

    fn begin_stop(&mut self) {
        self.is_stopping = true;
    }

    fn cancel_stop(&mut self) {
        self.is_stopping = false;
    }

    fn is_idle(&self) -> bool {
        self.in_flight == 0
    }

    fn finish(self) -> &'static str {
        "finished"
    }
}

/// Runs a task with these events as sources. Returns it with the channel for its reports.
fn run(
    worker: &Worker,
    events: &[Arc<Event>],
    rounds: usize,
    in_flight: usize,
) -> (RunningTask<&'static str>, Receiver<Wakeup>) {
    let (wakeups, reports) = channel();
    let task = worker.run(|sources| {
        let sources = (0..).zip(events).map(|(token, event)| {
            let event = Arc::clone(event);
            sources.add_event(event, Token(token))
        });
        Ok(Reporter {
            _sources: sources.collect::<Result<_, _>>()?,
            wakeups,
            rounds,
            in_flight,
            is_stopping: false,
        })
    });
    (task.unwrap(), reports)
}

fn event() -> Arc<Event> {
    Arc::new(Event::new().unwrap())
}

#[test]
fn a_task_is_told_which_source_is_ready() {
    let worker = Worker::start("test").unwrap();
    let events = [event(), event()];
    let (task, reports) = run(&worker, &events, 0, 0);
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    // The task never takes the events, and each signal is still reported once.
    for _ in 0..3 {
        events[1].signal();
        let expected = Wakeup::Ready(Token(1));
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(expected));
    }
    events[0].signal();
    let expected = Wakeup::Ready(Token(0));
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(expected));
    assert_eq!(task.stop().recv_timeout(DEADLINE), Ok("finished"));
    // The finished task has removed its sources, although the events still exist.
    events[0].signal();
    assert!(reports.recv_timeout(DEADLINE).is_err());
}

#[test]
fn a_busy_task_lets_others_run() {
    let worker = Worker::start("test").unwrap();
    let (busy, _reports) = run(&worker, &[], usize::MAX, 0);
    let events = [event()];
    let (_task, reports) = run(&worker, &events, 2, 0);
    for _ in 0..3 {
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    }
    events[0].signal();
    let expected = Wakeup::Ready(Token(0));
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(expected));
    assert_eq!(busy.stop().recv_timeout(DEADLINE), Ok("finished"));
}

/// A task that pauses for a fixed time after each wakeup.
struct Pausing {
    _source: Source<Arc<Event>>,
    wakeups: Sender<Wakeup>,
    pause: Duration,
}

impl Task for Pausing {
    type Output = ();

    fn run(&mut self, wakeup: Wakeup) -> Progress {
        let _ = self.wakeups.send(wakeup);
        Progress::Paused(Instant::now() + self.pause)
    }

    fn finish(self) {}
}

#[test]
fn a_task_goes_on_when_its_pause_is_over() {
    let worker = Worker::start("test").unwrap();
    let run = |event: &Arc<Event>, pause| {
        let (wakeups, reports) = channel();
        let task = worker.run(|sources| {
            Ok(Pausing {
                _source: sources.add_event(Arc::clone(event), Token(7))?,
                wakeups,
                pause,
            })
        });
        (task.unwrap(), reports)
    };
    let started = Instant::now();
    let (task, reports) = run(&event(), Duration::from_millis(20));
    for _ in 0..3 {
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    }
    assert!(started.elapsed() >= Duration::from_millis(40));
    assert_eq!(task.stop().recv_timeout(DEADLINE), Ok(()));

    // An event wakes it up during the pause, and the pause does not delay another task.
    let event = self::event();
    let (_task, reports) = run(&event, DEADLINE * 100);
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    event.signal();
    let expected = Wakeup::Ready(Token(7));
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(expected));
    let (_other, reports) = run(&self::event(), Duration::from_millis(1));
    for _ in 0..3 {
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    }
}

#[test]
fn of_two_parts_the_one_counts_that_goes_on_first() {
    let soon = Instant::now();
    let (soon, later) = (soon, soon + Duration::from_secs(1));
    let all = [
        Progress::More,
        Progress::Paused(soon),
        Progress::Paused(later),
        Progress::Waiting,
    ];
    for (first, one) in all.into_iter().enumerate() {
        for (second, other) in all.into_iter().enumerate() {
            assert_eq!(one.and(other), all[first.min(second)]);
        }
    }
}

#[test]
fn a_task_stops_once_nothing_is_in_flight() {
    let worker = Worker::start("test").unwrap();
    let events = [event()];
    let (task, reports) = run(&worker, &events, 0, 2);
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    let output = task.stop();
    // The stop can create new work.
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    for _ in 0..2 {
        assert!(output.recv_timeout(Duration::from_millis(20)).is_err());
        events[0].signal();
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Ready(Token(0))));
    }
    assert_eq!(output.recv_timeout(DEADLINE), Ok("finished"));
}

#[test]
fn a_task_can_go_on_until_it_has_stopped() {
    let worker = Worker::start("test").unwrap();
    let events = [event()];
    let (mut task, reports) = run(&worker, &events, 0, 1);
    assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    for _ in 0..3 {
        let (stopping, output) = task.begin_stop();
        assert!(output.recv_timeout(Duration::from_millis(5)).is_err());
        task = stopping.go_on(output);
        // The task checks its sources again, and its operation is still in flight.
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
    }
    let (stopping, output) = task.begin_stop();
    // An event has no effect if it arrives before the command to stop.
    let interval = Duration::from_millis(5);
    while reports.recv_timeout(interval) != Err(RecvTimeoutError::Disconnected) {
        events[0].signal();
    }
    // The cancellation is too late.
    let output = stopping.go_on(output).stop();
    // The task closes the channel for its reports shortly before the worker sends the output.
    assert_eq!(output.recv_timeout(DEADLINE), Ok("finished"));

    let (task, _reports) = run(&worker, &events, 0, 1);
    let (stopping, output) = task.begin_stop();
    drop(worker);
    let output = stopping.go_on(output).stop();
    assert_eq!(output.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn a_task_stops_when_its_handle_is_dropped() {
    let worker = Worker::start("test").unwrap();
    let (task, reports) = run(&worker, &[], 0, 0);
    drop(task);
    let last = std::iter::repeat_with(|| reports.recv_timeout(DEADLINE)).find_map(Result::err);
    assert_eq!(last, Some(RecvTimeoutError::Disconnected));
}

#[test]
fn a_worker_that_ends_finishes_what_is_idle() {
    let worker = Worker::start("test").unwrap();
    let (task, _reports) = run(&worker, &[], 0, 0);
    drop(worker);
    assert_eq!(task.stop().recv(), Ok("finished"));
}

#[test]
fn no_output_comes_from_a_worker_that_ended() {
    let worker = Worker::start("test").unwrap();
    let (task, _reports) = run(&worker, &[], 0, usize::MAX);
    drop(worker);
    assert!(task.stop().recv().is_err());
}

#[test]
fn a_worker_without_a_thread_waits_for_its_steps() {
    let worker = Worker::stepped().unwrap();
    let event = Arc::new(Event::new().unwrap());
    let (task, wakeups) = run(&worker, &[Arc::clone(&event)], 1, 0);
    assert!(wakeups.try_recv().is_err());
    let steps = || std::iter::from_fn(|| (worker.step(Duration::ZERO) == Step::Busy).then_some(()));
    // One step starts the task, and two run it.
    assert_eq!(steps().count(), 3);
    assert_eq!(wakeups.try_iter().count(), 2);
    event.signal();
    assert_eq!(steps().count(), 1);
    assert_eq!(
        wakeups.try_iter().collect::<Vec<_>>(),
        [Wakeup::Ready(Token(0))]
    );
    let output = task.stop();
    assert!(output.try_recv().is_err());
    assert_eq!(steps().count(), 1);
    assert_eq!(output.try_recv().unwrap(), "finished");
}

#[test]
fn a_task_that_pauses_can_be_woken_by_another_thread() {
    let worker = Worker::start("test").unwrap();
    let (wakeups, reports) = channel();
    let task = worker.run(|sources| {
        Ok(Pausing {
            _source: sources.add_event(event(), Token(0))?,
            wakeups,
            pause: Duration::from_hours(1),
        })
    });
    let task = task.unwrap();
    for _ in 0..3 {
        assert_eq!(reports.recv_timeout(DEADLINE), Ok(Wakeup::Continue));
        task.wake();
    }
}

/// A task that is blocked until the test sends a message or closes the channel.
struct Blocked {
    /// Receives a message immediately before the task blocks.
    started: Sender<()>,
    message: Receiver<()>,
}

impl Task for Blocked {
    type Output = ();

    fn run(&mut self, _wakeup: Wakeup) -> Progress {
        let _ = self.started.send(());
        let _ = self.message.recv();
        Progress::Waiting
    }

    fn finish(self) {}
}

#[test]
fn the_drop_of_a_detached_worker_does_not_wait() {
    let mut worker = Worker::start("test").unwrap();
    let (sender, message) = channel();
    let (started, start) = channel();
    let task = worker.run(|_| Ok(Blocked { started, message })).unwrap();
    // A task that is stopped earlier never runs.
    start.recv_timeout(DEADLINE).unwrap();
    let end = task.stop();
    let result = end.recv_timeout(Duration::from_millis(20));
    assert_eq!(result, Err(RecvTimeoutError::Timeout));
    worker.detach();
    // Without the detachment, this would wait forever.
    drop(worker);
    // The thread still finishes the task.
    drop(sender);
    end.recv_timeout(DEADLINE).unwrap();
}
