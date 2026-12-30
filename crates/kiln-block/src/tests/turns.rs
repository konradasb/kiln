//! Tests that run the worker of the device turn by turn.

use std::iter;

use kiln_event_loop::Step;
use kiln_overlay::WhenNew;

use super::*;

/// The size of a read. The device writes the zeros of four such reads in one turn.
const READ_SIZE: u64 = 1 << 20;

/// Starts a disk with an overlay, whose base ends before the disk does.
fn start(image: &Image) -> (Guest, Arc<Worker>) {
    let worker = Arc::new(Worker::stepped().unwrap());
    let disk = image.open(ImageAccess::ReadOnly).unwrap();
    let disk = disk.with_min_size(ByteSize::from_mib(2)).unwrap();
    let disk = disk.with_overlay(&image.overlay(), &[], WhenNew::Create);
    let workers = vec![Arc::clone(&worker)];
    let limits = RateLimits::default();
    let block = Block::new(workers, disk.unwrap(), image.1, rings(), limits);
    (Guest::start(block.unwrap(), FEATURE_FLUSH), worker)
}

/// Runs the worker until it is idle.
fn settle(worker: &Worker) {
    let is_idle = |_| worker.step(Duration::from_millis(20)) == Step::Idle;
    assert!((0..10_000).any(is_idle), "the device is never idle");
}

#[test]
fn an_idle_device_asks_for_notifications() {
    let image = Image::new();
    let (mut guest, worker) = start(&image);
    guest.write(DATA, &[0; 16]);
    for _ in 0..3 {
        settle(&worker);
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0x1000, 513)]);
        assert!(guest.drivers[0].must_notify().unwrap());
        while guest.drivers[0].take_used().unwrap().is_empty() {
            worker.step(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_stopping_device_completes_reads_of_many_zeros() {
    /// More reads than the device completes in the turns before and after the stop.
    const READS: usize = 24;

    let image = Image::new();
    let (mut guest, worker) = start(&image);
    settle(&worker);
    let sector = u64::try_from(SECTOR_COUNT).unwrap().to_le_bytes();
    guest.write(DATA, &[[0; 8], sector].concat());
    for _ in 0..READS {
        guest.ask(0, &[(DATA, 16)], &[(DATA + 0x1000, READ_SIZE + 1)]);
    }
    worker.step(Duration::ZERO);
    let mut queues = guest.device.stop();
    let stop = iter::repeat_with(|| {
        worker.step(Duration::ZERO);
        queues.wait(Duration::ZERO)
    });
    assert!(stop.take(10_000).flatten().next().is_some());
    assert_eq!(guest.answers(0, READS).len(), READS);
}
