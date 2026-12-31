//! Tests of the device with a simulated driver.

use std::thread::{self, JoinHandle};
use std::time::Instant;

use kiln_units::GuestAddress;
use kiln_virtio::DeviceUnderTest;

use super::*;

const DATA: u64 = DeviceUnderTest::<Balloon>::DATA;

/// Additional RAM, a multiple of the page size.
const PAGES: u64 = DATA + 0x10_0000;

/// The queues with all features accepted.
const INFLATE_QUEUE: usize = 0;
#[cfg(target_os = "linux")]
const DEFLATE_QUEUE: usize = 1;
const STATISTICS_QUEUE: usize = 2;
const HINTING_QUEUE: usize = 3;
const REPORTING_QUEUE: usize = 4;

const ALL_FEATURES: u64 =
    FEATURE_STATISTICS | FEATURE_DEFLATE_ON_OOM | FEATURE_HINTING | FEATURE_REPORTING;

/// The timeout for an expected response.
const PATIENCE: Duration = Duration::from_secs(10);

/// The timeout for a response that is not expected.
const BRIEFLY: Duration = Duration::from_millis(20);

fn balloon(mebibytes: u32) -> Balloon {
    let settings = BalloonSettings {
        target: ByteSize::from_mib(mebibytes),
        deflates_on_low_memory: true,
        is_reporting: true,
    };
    Balloon::new(Arc::new(Worker::start("test").unwrap()), settings).unwrap()
}

fn start(accepted: u64) -> DeviceUnderTest<Balloon> {
    DeviceUnderTest::start(balloon(0), accepted)
}

/// Writes a pattern to each page from [`PAGES`] on.
fn fill(guest: &DeviceUnderTest<Balloon>, count: u64) {
    for page in 0..count {
        guest.write(PAGES + page * 0x1000, &[7; 0x1000]);
    }
}

/// Returns which of these pages still have the pattern of [`fill`].
fn filled(guest: &DeviceUnderTest<Balloon>, count: u64) -> Vec<bool> {
    let first_byte = |page| guest.read(PAGES + page * 0x1000, 1)[0];
    (0..count).map(|page| first_byte(page) == 7).collect()
}

/// Returns the target size and the current size in the registers.
fn registers(balloon: &Balloon) -> [u32; 2] {
    let mut bytes = [0; 8];
    balloon.read_configuration(0, &mut bytes);
    let (numbers, _) = bytes.as_chunks();
    [numbers[0], numbers[1]].map(u32::from_le_bytes)
}

/// Writes statistics as a driver does, and returns the number of bytes.
fn write_statistics(guest: &DeviceUnderTest<Balloon>, entries: &[(u16, u64)]) -> u64 {
    let bytes: Vec<_> = entries
        .iter()
        .flat_map(|(tag, value)| [&tag.to_le_bytes()[..], &value.to_le_bytes()].concat())
        .collect();
    guest.write(DATA, &bytes);
    bytes.len().try_into().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn inflated_pages_are_discarded() {
    let mut guest = start(ALL_FEATURES);
    fill(&guest, 6);
    let first = u32::try_from(PAGES >> 12).unwrap();
    let numbers = [first + 4, first + 1, first + 2].map(u32::to_le_bytes);
    guest.write(DATA, &numbers.concat());
    guest.ask(INFLATE_QUEUE, &[(DATA, 12)], &[]);
    guest.answers(INFLATE_QUEUE, 1);
    assert_eq!(filled(&guest, 6), [true, false, false, true, false, true]);

    // A deflate request requires no action of the host.
    guest.ask(DEFLATE_QUEUE, &[(DATA, 12)], &[]);
    guest.answers(DEFLATE_QUEUE, 1);
    fill(&guest, 6);
    assert_eq!(filled(&guest, 6), [true; 6]);
}

#[cfg(target_os = "linux")]
#[test]
fn a_request_can_exceed_the_page_count_of_linux() {
    const COUNT: u64 = 300;
    let mut guest = start(ALL_FEATURES);
    fill(&guest, COUNT);
    let first = u32::try_from(PAGES >> 12).unwrap();
    let numbers = (first..).take(COUNT.try_into().unwrap());
    let numbers: Vec<_> = numbers.map(u32::to_le_bytes).collect();
    guest.write(DATA, &numbers.concat());
    guest.ask(INFLATE_QUEUE, &[(DATA, COUNT * 4)], &[]);
    guest.answers(INFLATE_QUEUE, 1);
    assert_eq!(filled(&guest, COUNT), [false; 300]);
}

#[test]
fn a_page_list_has_a_maximum_length() {
    // The list names the unused page 0 4096 times before it names another page.
    let mut guest = start(ALL_FEATURES);
    fill(&guest, 1);
    let first = u32::try_from(PAGES >> 12).unwrap();
    guest.write(DATA + 4096 * 4, &first.to_le_bytes());
    guest.ask(INFLATE_QUEUE, &[(DATA, 4097 * 4)], &[]);
    guest.answers(INFLATE_QUEUE, 1);
    assert_eq!(filled(&guest, 1), [true]);
}

#[cfg(target_os = "linux")]
#[test]
fn reported_pages_are_discarded() {
    let mut guest = start(ALL_FEATURES);
    fill(&guest, 8);
    // The last range contains only one complete page.
    let ranges = [(PAGES, 0x2000), (PAGES + 0x4800, 0x2000)];
    guest.ask(REPORTING_QUEUE, &[], &ranges);
    guest.answers(REPORTING_QUEUE, 1);
    let expected = [false, false, true, true, true, false, true, true];
    assert_eq!(filled(&guest, 8), expected);
}

#[cfg(target_os = "linux")]
#[test]
fn queue_indices_depend_on_the_accepted_features() {
    let mut guest = start(FEATURE_REPORTING);
    fill(&guest, 2);
    guest.ask(STATISTICS_QUEUE, &[], &[(PAGES, 0x1000)]);
    guest.answers(STATISTICS_QUEUE, 1);
    assert_eq!(filled(&guest, 2), [false, true]);
    // This index has no queue.
    guest.ask(HINTING_QUEUE, &[], &[(PAGES + 0x1000, 0x1000)]);
    let queues = guest.stop();
    assert_eq!(queues.len(), 5);
    assert_eq!(filled(&guest, 2), [false, true]);
}

#[test]
fn a_buffer_outside_ram_stops_the_driver() {
    let end = DeviceUnderTest::<Balloon>::RAM.as_u64();
    let mut guest = start(ALL_FEATURES);
    guest.write(DATA, &u32::MAX.to_le_bytes());
    guest.ask(INFLATE_QUEUE, &[(DATA, 4)], &[]);
    guest.wait_until_broken();

    let mut guest = start(ALL_FEATURES);
    guest.ask(REPORTING_QUEUE, &[], &[(end - 0x1000, 0x2000)]);
    guest.wait_until_broken();
}

#[test]
fn a_driver_receives_the_target_size_and_reports_its_own() {
    let guest = DeviceUnderTest::start(balloon(1), ALL_FEATURES);
    let balloon = &guest.device;
    assert_eq!(registers(balloon), [256, 0]);
    assert_eq!(balloon.size(), ByteSize::ZERO);

    balloon.write_configuration(4, &200_u32.to_le_bytes());
    // All other registers are read-only.
    balloon.write_configuration(0, &5_u32.to_le_bytes());
    balloon.write_configuration(4, &[1, 2]);
    balloon.write_configuration(u64::MAX, &[1, 2, 3, 4]);
    assert_eq!(registers(balloon), [256, 200]);
    assert_eq!(balloon.size(), ByteSize::from_kib(800));

    balloon.set_target(ByteSize::from_mib(2));
    assert_eq!(registers(balloon), [512, 200]);
    assert_eq!(balloon.target(), ByteSize::from_mib(2));

    // The next driver starts with an empty balloon and the same target size.
    drop(guest.stop());
    balloon.forget_driver();
    assert_eq!(registers(balloon), [512, 0]);
}

#[test]
fn a_restored_balloon_has_its_saved_size() {
    let saved = [256_u32.to_le_bytes(), 200_u32.to_le_bytes()].concat();
    let same = balloon(1);
    same.restore_configuration(&saved);
    assert_eq!(registers(&same), [256, 200]);
    assert!(!same.registers.announce_target());

    let larger = balloon(2);
    larger.restore_configuration(&saved);
    assert_eq!(registers(&larger), [512, 200]);
    assert!(larger.registers.announce_target());
    assert!(!larger.registers.announce_target());
}

#[test]
fn a_restored_driver_learns_the_end_of_a_hinting_run() {
    let commands = [
        (hinting::STOP, hinting::STOP),
        (hinting::DONE, hinting::DONE),
        // The run of the original VM.
        (7, hinting::DONE),
    ];
    for (saved, expected) in commands {
        let original = balloon(1);
        original.registers.set_hinting_command(saved);
        let mut registers = [0; 12];
        original.read_configuration(0, &mut registers);
        let copy = balloon(1);
        copy.restore_configuration(&registers);
        let mut command = [0; 4];
        copy.read_configuration(8, &mut command);
        assert_eq!(u32::from_le_bytes(command), expected);
    }
}

#[test]
fn statistics_are_requested_from_the_driver_on_demand() {
    let mut guest = start(ALL_FEATURES);
    // These statistics precede the request.
    let size = write_statistics(&guest, &[(4, 1)]);
    guest.ask(STATISTICS_QUEUE, &[(DATA, size)], &[]);

    let asking = thread::scope(|scope| {
        let balloon = &guest.device;
        let asking = scope.spawn(|| balloon.statistics(PATIENCE));
        // The driver receives its buffer, and responds.
        let deadline = Instant::now() + PATIENCE;
        while guest.drivers[STATISTICS_QUEUE]
            .take_used()
            .unwrap()
            .is_empty()
        {
            assert!(Instant::now() < deadline);
        }
        let sizes = [(0, 1 << 20), (1, 2 << 20), (4, 5 << 20), (5, 9 << 20)];
        let caches = [(6, 6 << 20), (7, 7 << 20)];
        let counts = [(10, 3), (99, 1), (2, 8), (3, 4)];
        let entries = [&sizes[..], &caches, &counts].concat();
        let size = write_statistics(&guest, &entries);
        let buffer = kiln_virtio::Buffer {
            address: GuestAddress::new(DATA),
            size: ByteSize::from_bytes(size),
        };
        guest.drivers[STATISTICS_QUEUE].add(&[buffer], &[]).unwrap();
        guest.notify(STATISTICS_QUEUE);
        asking.join().unwrap()
    });
    let expected = GuestStatistics {
        swapped_in: Some(ByteSize::from_mib(1)),
        swapped_out: Some(ByteSize::from_mib(2)),
        major_faults: Some(8),
        minor_faults: Some(4),
        free: Some(ByteSize::from_mib(5)),
        total: Some(ByteSize::from_mib(9)),
        available: Some(ByteSize::from_mib(6)),
        file_caches: Some(ByteSize::from_mib(7)),
        out_of_memory_kills: Some(3),
    };
    assert_eq!(asking, Some(expected));
}

#[test]
fn a_silent_driver_causes_a_timeout() {
    let guest = start(ALL_FEATURES);
    assert_eq!(guest.device.statistics(BRIEFLY), None);
}

#[test]
fn the_buffer_for_statistics_survives_a_pause() {
    let mut guest = start(ALL_FEATURES);
    let size = write_statistics(&guest, &[(4, 1)]);
    guest.ask(STATISTICS_QUEUE, &[(DATA, size)], &[]);
    // The device takes the buffer without a response that the test could wait for.
    thread::sleep(BRIEFLY);
    let queues = guest.stop();
    let statistics = &queues[STATISTICS_QUEUE];
    assert_eq!(statistics.queue.state().unwrap().position, 0);

    // The statistics from before the pause are not a response, but the buffer remains usable.
    guest.resume(queues);
    assert_eq!(guest.device.statistics(BRIEFLY), None);
    guest.answers(STATISTICS_QUEUE, 1);
}

/// Returns the command ID of free page hinting that the driver reads.
fn hinting_command(balloon: &Balloon) -> u32 {
    let mut bytes = [0; 4];
    balloon.read_configuration(8, &mut bytes);
    u32::from_le_bytes(bytes)
}

/// Starts a hinting run in another thread, and returns once the driver can read its command ID.
fn start_run(
    guest: &DeviceUnderTest<Balloon>,
    command: u32,
    timeout: Duration,
) -> JoinHandle<Vec<RamRange>> {
    let hinting = Arc::clone(&guest.device.hinting);
    let registers = Arc::clone(&guest.device.registers);
    let announce = move || registers.set_hinting_command(command);
    let run = thread::spawn(move || hinting.run(command, announce, timeout));
    let deadline = Instant::now() + PATIENCE;
    while hinting_command(&guest.device) != command {
        assert!(Instant::now() < deadline);
    }
    run
}

/// Sends buffers on the hinting queue as a driver does: command IDs, or ranges at these pages.
fn send_hints(guest: &mut DeviceUnderTest<Balloon>, buffers: &[Result<u32, (u64, u64)>]) {
    for buffer in buffers {
        match buffer {
            Ok(command) => {
                guest.write(DATA, &command.to_le_bytes());
                guest.ask(HINTING_QUEUE, &[(DATA, 4)], &[]);
            }
            Err((page, count)) => {
                let range = (PAGES + page * 0x1000, count * 0x1000);
                guest.ask(HINTING_QUEUE, &[], &[range]);
            }
        }
        guest.answers(HINTING_QUEUE, 1);
    }
}

/// Returns hints in the format of [`send_hints`].
fn pages_of(hints: &[RamRange]) -> Vec<(u64, u64)> {
    let page = |range: &RamRange| (range.start.as_u64() - PAGES) / 0x1000;
    let hints = hints.iter();
    hints
        .map(|range| (page(range), range.size.as_u64() / 0x1000))
        .collect()
}

#[test]
fn hints_are_returned_and_the_memory_is_kept() {
    let mut guest = start(ALL_FEATURES);
    fill(&guest, 8);
    // No run is active, so these hints are ignored.
    send_hints(&mut guest, &[Err((0, 1)), Ok(7), Err((0, 1))]);
    let started = Instant::now();
    let run = start_run(&guest, 9, PATIENCE);
    let buffers = [
        // The end of a run that has timed out.
        Err((1, 1)),
        Ok(hinting::STOP),
        Ok(8),
        Err((1, 1)),
        Ok(9),
        Err((4, 1)),
        // Only the command to stop ends the run.
        Ok(9),
        Err((3, 1)),
        Err((5, 2)),
        Err((0, 1)),
        Ok(hinting::STOP),
        Err((7, 1)),
    ];
    send_hints(&mut guest, &buffers);
    assert_eq!(pages_of(&run.join().unwrap()), [(3, 4), (0, 1)]);
    // The command to stop has ended the run, and not the timeout.
    assert!(started.elapsed() < PATIENCE);
    assert_eq!(filled(&guest, 8), [true; 8]);
    guest.device.end_hinting();
    assert_eq!(hinting_command(&guest.device), hinting::DONE);
}

#[test]
fn a_run_that_times_out_returns_partial_hints() {
    let mut guest = start(ALL_FEATURES);
    // On a busy host, the hints below can need a part of this time.
    let run = start_run(&guest, 9, Duration::from_secs(2));
    send_hints(&mut guest, &[Ok(9), Err((2, 2))]);
    assert_eq!(pages_of(&run.join().unwrap()), [(2, 2)]);

    // Late hints are not part of the next run.
    let run = start_run(&guest, 10, PATIENCE);
    let buffers = [Err((4, 1)), Ok(hinting::STOP), Ok(10), Ok(hinting::STOP)];
    send_hints(&mut guest, &buffers);
    assert_eq!(run.join().unwrap(), []);
}

#[test]
fn the_queues_depend_on_the_offered_features() {
    let mut settings = BalloonSettings {
        target: ByteSize::ZERO,
        deflates_on_low_memory: true,
        is_reporting: true,
    };
    let offered = |settings| {
        let worker = Arc::new(Worker::start("test").unwrap());
        let balloon = Balloon::new(worker, settings).unwrap();
        (balloon.features(), balloon.queue_sizes().len())
    };
    assert_eq!(offered(settings), (ALL_FEATURES, 5));
    settings.is_reporting = false;
    assert_eq!(offered(settings), (ALL_FEATURES & !FEATURE_REPORTING, 4));
}

#[test]
fn a_driver_without_hinting_causes_no_wait() {
    let guest = start(FEATURE_REPORTING);
    assert_eq!(guest.device.hint_free_memory(PATIENCE).unwrap(), []);
    guest.device.end_hinting();
    assert_eq!(hinting_command(&guest.device), hinting::STOP);
    let unused = balloon(0);
    assert_eq!(unused.hint_free_memory(PATIENCE).unwrap(), []);
}
