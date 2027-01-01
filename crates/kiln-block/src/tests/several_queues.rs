//! Tests of disks with several queues.

use kiln_overlay::{Layers, Overlay, Place, WhenNew};

use super::*;

/// The number of queues.
const QUEUES: usize = 4;

/// The files of a disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Files {
    /// The image, which the guest writes to.
    Image,
    /// The image and an overlay.
    Overlay,
}

/// The number of workers that share the queues, and the method of the disk. Synchronous requests
/// need a worker for each queue.
type Service = (usize, IoMethod);

/// The tested combinations.
const SERVICES: [Service; 5] = [
    (1, IoMethod::IoUring),
    (2, IoMethod::IoUring),
    (QUEUES, IoMethod::IoUring),
    (QUEUES, IoMethod::SynchronousWrites),
    (QUEUES, IoMethod::Synchronous),
];

/// Starts a disk with several queues.
fn start(image: &Image, files: Files, (worker_count, method): Service) -> Guest {
    let workers: Vec<_> = (0..worker_count)
        .map(|_| Arc::new(Worker::start("test").unwrap()))
        .collect();
    let workers = workers.iter().cycle().take(QUEUES).cloned().collect();
    let disk = match files {
        Files::Image => image.open(ImageAccess::ReadWrite).unwrap(),
        Files::Overlay => {
            let base = image.open(ImageAccess::ReadOnly).unwrap();
            base.with_overlay(&image.overlay(), &[], WhenNew::Create)
                .unwrap()
        }
    };
    let block = Block::new(workers, disk, method, rings(), RateLimits::default()).unwrap();
    let guest = Guest::start(block, FEATURE_FLUSH | FEATURE_SEVERAL_QUEUES);
    assert_eq!(guest.drivers.len(), QUEUES);
    guest
}

/// Returns all combinations of files and services.
fn variants() -> impl Iterator<Item = (Files, Service)> {
    [Files::Image, Files::Overlay]
        .into_iter()
        .flat_map(|files| SERVICES.map(|service| (files, service)))
}

/// Returns the address of the memory for a request. No other request in flight uses it.
fn slot(queue: usize, number: u64) -> u64 {
    DATA + (u64::try_from(queue).unwrap() * 32 + number) * 0x1000
}

/// Submits a request for one sector, without waiting for it.
fn submit(guest: &mut Guest, queue: usize, number: u64, kind: u32, sector: u64) {
    let address = slot(queue, number);
    let header = [kind.to_le_bytes(), [0; 4]].concat();
    guest.write(address, &[&header[..], &sector.to_le_bytes()].concat());
    guest.write(address + 0xfff, &[0xff]);
    let (header, data) = ((address, 16), (address + 0x200, 512));
    let status = (address + 0xfff, 1);
    match kind {
        READ => guest.ask(queue, &[header], &[data, status]),
        WRITE => guest.ask(queue, &[header, data], &[status]),
        _ => guest.ask(queue, &[header], &[status]),
    };
}

/// Returns the status of a request.
fn status(guest: &Guest, queue: usize, number: u64) -> u8 {
    guest.read(slot(queue, number) + 0xfff, 1)[0]
}

/// Returns whether the file of the overlay contains a sector durably, as far as a reader can tell.
fn is_committed(image: &Image, sector: u64) -> bool {
    let file = File::open(image.overlay()).unwrap();
    let count = overlays::COUNT;
    let overlay = Overlay::open(&file, count, Layers::none(count), WhenNew::Refuse).unwrap();
    overlay.run(sector..sector + 1).place == Place::Overlay
}

#[test]
fn the_driver_learns_the_number_of_queues() {
    let queue_count = |guest: &Guest| {
        let mut count = [0; 2];
        guest.device.read_configuration(34, &mut count);
        let is_offered = guest.device.features() & FEATURE_SEVERAL_QUEUES != 0;
        (u16::from_le_bytes(count), is_offered)
    };
    let image = Image::new();
    assert_eq!(
        queue_count(&start(&image, Files::Image, SERVICES[0])),
        (4, true)
    );
    assert_eq!(
        queue_count(&image.start(ImageAccess::ReadWrite, 0)),
        (0, false)
    );
}

#[test]
fn a_disk_continues_after_starts_without_resources() {
    for (files, service) in variants() {
        let image = Image::new();
        let mut guest = start(&image, files, service);
        submit(&mut guest, 0, 0, WRITE, 9);
        guest.answers(0, 1);
        let queues = guest.stop();
        // Each queue has at least one event source, and no attempt keeps its rings or the overlay.
        assert!(guest.resume_after_shortages(&queues) > 0, "{service:?}");
        for queue in 0..QUEUES {
            submit(&mut guest, queue, 1, READ, 9);
            guest.answers(queue, 1);
            let data = guest.read(slot(queue, 1) + 0x200, 512);
            assert_eq!(data, guest.read(slot(0, 0) + 0x200, 512));
        }
        submit(&mut guest, 1, 2, FLUSH, 0);
        guest.answers(1, 1);
        assert_eq!(guest.read(slot(1, 2) + 0xfff, 1), [DONE]);
    }
}

#[test]
fn the_end_of_a_copy_releases_the_held_writes_of_all_queues() {
    let image = Image::new();
    let service = (QUEUES, IoMethod::Synchronous);
    let mut guest = start(&image, Files::Overlay, service);
    for sector in 0..4 {
        submit(&mut guest, 0, sector, WRITE, sector);
    }
    guest.answers(0, 4);
    let target = image.overlay().with_extension("copy");
    // The tasks observe a signal at different times.
    for round in 0..200 {
        let queues = guest.stop();
        let copy = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
        guest.device.guard_copy(copy.guard());
        guest.resume(queues);
        for queue in 0..QUEUES {
            let sector = u64::try_from(queue).unwrap();
            submit(&mut guest, queue, 0, WRITE, sector);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while copy.guard().next_urgent().is_none() {
            assert!(Instant::now() < deadline, "round {round}: no write is held");
            thread::yield_now();
        }
        let file = File::create(&target).unwrap();
        let written = write_copies(&[(&copy, &file)], |_| true).unwrap();
        assert!(written.is_continue());
        for queue in 0..QUEUES {
            guest.answers(queue, 1);
            assert_eq!(status(&guest, queue, 0), DONE, "round {round}");
        }
    }
}

#[test]
fn all_queues_reach_the_same_disk() {
    for (files, service) in variants() {
        let image = Image::new();
        let mut guest = start(&image, files, service);
        for queue in 0..QUEUES {
            for number in 0..16 {
                let sector = u64::try_from(queue).unwrap() * 16 + number;
                let value = u8::try_from(0x80 + sector).unwrap();
                guest.write(slot(queue, number) + 0x200, &[value; SECTOR]);
                submit(&mut guest, queue, number, WRITE, sector);
            }
        }
        for queue in 0..QUEUES {
            guest.answers(queue, 16);
        }
        // Each queue reads what another one has written.
        for queue in 0..QUEUES {
            let other = (queue + 1) % QUEUES;
            for number in 0..16 {
                let sector = u64::try_from(other).unwrap() * 16 + number;
                submit(&mut guest, queue, number, READ, sector);
            }
            guest.answers(queue, 16);
            for number in 0..16 {
                let sector = other * 16 + usize::try_from(number).unwrap();
                let value = u8::try_from(0x80 + sector).unwrap();
                assert_eq!(status(&guest, queue, number), DONE);
                assert_eq!(
                    guest.read(slot(queue, number) + 0x200, SECTOR),
                    [value; SECTOR]
                );
            }
        }
        let activity = guest.device.activity();
        assert_eq!((activity.read.count, activity.written.count), (64, 64));
    }
}

#[test]
fn a_flush_covers_the_writes_of_all_queues() {
    for service in SERVICES {
        let image = Image::new();
        let mut guest = start(&image, Files::Overlay, service);
        for round in 0..50 {
            let writer = usize::try_from(round).unwrap() % QUEUES;
            submit(&mut guest, writer, 0, WRITE, round);
            guest.answers(writer, 1);
            // One of these tasks executes the commit for the others.
            for queue in 0..QUEUES {
                submit(&mut guest, queue, 1, FLUSH, 0);
                submit(&mut guest, queue, 2, FLUSH, 0);
            }
            for queue in 0..QUEUES {
                guest.answers(queue, 2);
                assert_eq!(status(&guest, queue, 1), DONE);
                assert_eq!(status(&guest, queue, 2), DONE);
            }
            assert!(is_committed(&image, round));
        }
        assert_eq!(guest.device.activity().flushes, 400);
    }
}

#[test]
fn the_queues_continue_after_a_stop_at_any_time() {
    for (files, service) in variants() {
        let image = Image::new();
        let mut guest = start(&image, files, service);
        for round in 0..50 {
            for queue in 0..QUEUES {
                for (number, kind) in [(0, WRITE), (1, FLUSH), (2, READ), (3, FLUSH)] {
                    submit(&mut guest, queue, number, kind, round);
                }
            }
            if round % 2 == 0 {
                // The device may have stopped already.
                let stopping = guest.device.stop();
                if let Err(mut queues) = guest.device.cancel_stop(stopping) {
                    let queues = queues.wait(Duration::from_secs(10)).unwrap();
                    assert_eq!(queues.len(), QUEUES);
                    guest.resume(queues);
                }
            } else {
                let queues = guest.stop();
                assert_eq!(queues.len(), QUEUES);
                guest.resume(queues);
            }
            for queue in 0..QUEUES {
                guest.answers(queue, 4);
            }
        }
        assert!(!guest.signal.is_broken());
        assert_eq!(guest.device.activity().failures, 0);
    }
}

#[test]
fn a_broken_queue_does_not_block_the_others() {
    for (files, service) in variants() {
        for round in 0..20 {
            let image = Image::new();
            let mut guest = start(&image, files, service);
            let broken = round % QUEUES;
            for queue in 0..QUEUES {
                submit(&mut guest, queue, 0, WRITE, 7);
                submit(&mut guest, queue, 1, FLUSH, 0);
            }
            // This chain has no space for a status. The task of the queue may be executing a
            // commit that the other queues wait for.
            guest.ask(broken, &[(DATA, 16)], &[]);
            guest.wait_until_broken();
            for queue in (0..QUEUES).filter(|queue| *queue != broken) {
                guest.answers(queue, 2);
                assert_eq!(status(&guest, queue, 1), DONE);
            }
            assert_eq!(guest.stop().len(), QUEUES);
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn writes_of_all_queues_wait_for_the_copy_of_a_snapshot() {
    for service in SERVICES {
        let image = Image::new();
        let mut guest = start(&image, Files::Overlay, service);
        for sector in 0..4 {
            submit(&mut guest, 0, sector, WRITE, sector);
        }
        guest.answers(0, 4);
        let queues = guest.stop();
        let copy = guest.device.disk_copy(SnapshotBasis::ListedLayers).unwrap();
        guest.device.guard_copy(copy.guard());
        guest.resume(queues);
        for queue in 0..QUEUES {
            submit(&mut guest, queue, 5, WRITE, u64::try_from(queue).unwrap());
        }
        thread::sleep(Duration::from_millis(20));
        for driver in &mut guest.drivers {
            assert_eq!(driver.take_used().unwrap().len(), 0);
        }
        let path = image.new_overlay("merged");
        let file = File::create(&path).unwrap();
        let written = write_copies(&[(&copy, &file)], |_| true).unwrap();
        assert!(written.is_continue());
        for queue in 0..QUEUES {
            guest.answers(queue, 1);
            assert_eq!(status(&guest, queue, 5), DONE);
        }
    }
}

#[test]
fn flushes_of_all_queues_wait_for_the_layer_below() {
    for service in SERVICES {
        let image = Image::new();
        let mut guest = start(&image, Files::Overlay, service);
        submit(&mut guest, 0, 0, WRITE, 1);
        guest.answers(0, 1);
        let queues = guest.stop();
        let new = NewOverlay::create(&image.new_overlay("upper")).unwrap();
        let outcome = guest.device.freeze_overlay(new).unwrap();
        guest.resume(queues);
        let FreezeOutcome::Frozen {
            settler: Some(settler),
        } = outcome
        else {
            unreachable!("the overlay is not empty");
        };
        for queue in 0..QUEUES {
            submit(&mut guest, queue, 1, FLUSH, 0);
            submit(&mut guest, queue, 2, READ, 1);
        }
        for queue in 0..QUEUES {
            guest.answers(queue, 1);
            assert_eq!(status(&guest, queue, 1), 0xff);
            assert_eq!(status(&guest, queue, 2), DONE);
        }
        settler.run(WhenFull::Fail).unwrap();
        for queue in 0..QUEUES {
            guest.answers(queue, 1);
            assert_eq!(status(&guest, queue, 1), DONE);
        }
    }
}
