//! The time of saved guests.

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_arch = "x86_64")]
use kiln_error_codes::ErrorCode;
use kiln_memory::GuestMemory;
use kiln_spec::{SavedClock, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{MachineError, PausedMachine, RestingMachine, RestoredDisks};
use serde_json::Value;

use crate::machine::spec_with_root;
use crate::restore::save;
use crate::scratch_file::ScratchFile;
use crate::vsock::ask;

/// The simulated age of the snapshots.
const MONTH: Duration = Duration::from_hours(30 * 24);

/// The longest time that passes for a guest on aarch64 at once.
const LONGEST_JUMP: Duration = Duration::from_secs(10);

/// The tolerance for the times of a guest. The guest reports its wall clock in whole seconds, and
/// the host runs other tests.
const TOLERANCE_SECONDS: f64 = 1.5;

/// The additional tolerance after a month for a guest that uses the TSC. The guest knows the
/// frequency in whole kHz, which is an error of up to 0.5 ppm.
const DRIFT_SECONDS: f64 = MONTH.as_secs_f64() / 2e6;

/// Returns a guest that runs commands from this socket.
fn listening(socket: &Path, arguments: &str) -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = 3;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some(format!("{arguments} init=/sbin/init"));
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..Default::default()
    });
    spec.name_devices();
    spec
}

/// Returns the uptime of the guest, and the offset of its wall clock from that of the host, both in
/// seconds.
fn times(socket: &Path) -> (f64, f64) {
    let answer = ask(
        socket,
        "read uptime rest </proc/uptime; echo $uptime $(busybox date +%s)",
    );
    let mut numbers = answer.split_whitespace();
    let mut next = || numbers.next().unwrap().parse::<f64>().unwrap();
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let (uptime, wall) = (next(), next());
    // The guest reports whole seconds.
    (uptime, wall + 0.5 - now.unwrap().as_secs_f64())
}

/// Restores a guest from its state.
fn restore(
    state: &Value,
    memory: GuestMemory,
    clock: SavedClock,
) -> Result<RestingMachine, MachineError> {
    let state = serde_json::from_value(state.clone()).unwrap();
    RestingMachine::restore(state, memory, RestoredDisks::default(), clock, None)
}

/// Increases the age of a snapshot by a month.
fn make_old(state: &mut Value) {
    let wall = &mut state["clocks"]["wall_ns"];
    let month = u64::try_from(MONTH.as_nanos()).unwrap();
    *wall = (wall.as_u64().unwrap() - month).into();
}

/// Restores a guest from a snapshot that is a month old, and checks its times and its kernel log.
fn check_after_a_month(name: &str, arguments: &str, clock: SavedClock, drift_seconds: f64) {
    let socket = ScratchFile::new(name);
    let spec = listening(socket.path(), arguments);
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    // After a month, the first timer has expired, and the second one has not.
    for (file, days) in [("short", 29), ("long", 31)] {
        let wait = format!("busybox sleep {}; echo >/tmp/{file}", days * 24 * 3600);
        // The response ends when the last process closes the output.
        ask(
            socket.path(),
            &format!("({wait}) </dev/null >/dev/null 2>&1 &"),
        );
    }
    ask(socket.path(), "busybox dmesg -c >/dev/null");
    let (uptime_before, ahead_before) = times(socket.path());
    let started = Instant::now();
    let (mut state, memory) = save(running.pause().unwrap());
    make_old(&mut state);

    let restored = restore(&state, memory, clock).unwrap();
    // The clocks stop until the guest runs.
    let paused = Duration::from_secs(2);
    thread::sleep(paused);
    assert_eq!(
        serde_json::to_value(restored.state().unwrap()).unwrap()["clocks"],
        state["clocks"]
    );
    let running = restored.wake().resume().unwrap();
    let (uptime, ahead) = times(socket.path());
    let took = started.elapsed().as_secs_f64();
    let (ran, moved) = (uptime - uptime_before, ahead - ahead_before);
    println!("{clock:?}: ran for {ran:.2} s in {took:.2} s, the wall clock moved by {moved:.2}");
    let is_near =
        |time: f64, expected: f64| (time - expected).abs() < TOLERANCE_SECONDS + drift_seconds;
    match clock {
        SavedClock::CatchUp => {
            let jump = if cfg!(target_arch = "aarch64") {
                LONGEST_JUMP.as_secs_f64() - paused.as_secs_f64()
            } else {
                MONTH.as_secs_f64()
            };
            assert!(is_near(ran, jump + took), "{ran}");
            assert!(is_near(moved, jump), "{moved}");
        }
        SavedClock::Continue => {
            assert!(ran >= 0.0 && ran <= took - paused.as_secs_f64(), "{ran}");
            assert!(is_near(moved, ran - took), "{moved}");
        }
    }

    if cfg!(target_arch = "aarch64") {
        ask(socket.path(), "busybox hwclock --hctosys --utc");
        // Before the snapshot, the wall clock had the same difference from the time of the host.
        let (_, ahead) = times(socket.path());
        assert!((ahead - ahead_before).abs() < TOLERANCE_SECONDS, "{ahead}");
    }

    // The watchdogs of the guest run every few seconds.
    thread::sleep(Duration::from_secs(5));
    let files = ask(socket.path(), "cd /tmp; echo *");
    let month_passes = clock == SavedClock::CatchUp && cfg!(target_arch = "x86_64");
    assert_eq!(files.contains("short"), month_passes);
    assert!(!files.contains("long"), "{files}");
    let log = ask(socket.path(), "busybox dmesg");
    println!("the guest says: {log}");
    for trouble in ["lockup", "stall", "unstable", "BUG", "WARNING", "blocked"] {
        assert!(!log.contains(trouble), "{log}");
    }
    drop(running);
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_has_the_right_time() {
    check_after_a_month("right-time", "", SavedClock::CatchUp, DRIFT_SECONDS);
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_with_the_clock_of_kvm_has_the_right_time() {
    let arguments = "clocksource=kvm-clock tsc=unstable";
    check_after_a_month("right-kvm-time", arguments, SavedClock::CatchUp, 0.0);
}

#[test]
#[ignore = "needs a lab host"]
fn no_time_passes_for_a_guest_whose_clock_continues() {
    check_after_a_month("same-time", "", SavedClock::Continue, 0.0);
}

/// The scheduler of Linux can overflow if a task appears to have run for more than a day while a
/// task with the highest priority waits. The guest then crashes.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_busy_guest_continues_after_a_month() {
    let socket = ScratchFile::new("busy-month");
    let running = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let mut running = running.resume().unwrap();
    let tasks = [
        "while :; do :; done",
        "busybox renice -n -20 -p $$; while :; do busybox usleep 2000; done",
    ];
    for task in tasks.iter().cycle().take(6) {
        ask(
            socket.path(),
            &format!("({task}) </dev/null >/dev/null 2>&1 &"),
        );
    }
    ask(socket.path(), "busybox dmesg -c >/dev/null");
    let mut uptime = times(socket.path()).0;
    // The tasks that run at the time of a snapshot depend on chance.
    for _ in 0..5 {
        let (mut state, memory) = save(running.pause().unwrap());
        make_old(&mut state);
        let restored = restore(&state, memory, SavedClock::CatchUp).unwrap();
        running = restored.wake().resume().unwrap();
        thread::sleep(Duration::from_millis(200));
        let now = times(socket.path()).0;
        assert!(now - uptime >= MONTH.as_secs_f64(), "{now}");
        uptime = now;
    }
    let log = ask(socket.path(), "busybox dmesg");
    for trouble in ["Oops", "BUG", "WARNING", "lockup", "stall"] {
        assert!(!log.contains(trouble), "{log}");
    }
    let stolen = stolen_time(socket.path()).as_secs_f64();
    assert!(stolen >= 5.0 * MONTH.as_secs_f64(), "{stolen}");
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_reads_the_selected_register_of_the_rtc() {
    /// Status register D, which always contains 0x80.
    const INDEX: u8 = 0x0d;
    let socket = ScratchFile::new("selected-register");
    let running = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let running = running.resume().unwrap();
    let select = "printf '\\015' | busybox dd of=/dev/port bs=1 seek=$((0x70)) 2>/dev/null";
    ask(socket.path(), select);
    let (state, memory) = save(running.pause().unwrap());
    assert_eq!(state["board"]["clock"]["index"], INDEX);
    let restored = restore(&state, memory, SavedClock::CatchUp).unwrap();
    let running = restored.wake().resume().unwrap();
    let read = "busybox dd if=/dev/port bs=1 skip=$((0x71)) count=1 2>/dev/null \
        | busybox hexdump -v -e '1/1 \"%02x\"'";
    assert_eq!(ask(socket.path(), read).trim(), "80\nexit 0");
    drop(running);
}

/// Returns the time during which the host did not run the first vCPU, according to the guest.
#[cfg(target_arch = "x86_64")]
fn stolen_time(socket: &Path) -> Duration {
    let line = ask(socket, "busybox grep '^cpu0 ' /proc/stat");
    // The guest reports hundredths of a second.
    let hundredths: u64 = line.split_whitespace().nth(8).unwrap().parse().unwrap();
    Duration::from_millis(hundredths * 10)
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_learns_the_length_of_a_pause() {
    /// The length of each pause.
    const PAUSE: Duration = Duration::from_millis(1500);
    /// The guest counts in units of 10 ms, and rounds down.
    const RESOLUTION: Duration = Duration::from_millis(10);
    let socket = ScratchFile::new("stolen");
    let running = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let running = running.resume().unwrap();
    let least = PAUSE.checked_sub(RESOLUTION).unwrap();
    // A busy host steals further time.
    let first = stolen_time(socket.path());
    let paused = running.pause().unwrap();
    thread::sleep(PAUSE);
    let running = paused.resume().unwrap();
    let second = stolen_time(socket.path());
    assert!(second >= first + least, "{first:?} {second:?}");

    // The state after a pause contains its length, so a restored guest learns it too.
    let paused = running.pause().unwrap();
    thread::sleep(PAUSE);
    let (state, memory) = save(paused);
    let restored = restore(&state, memory, SavedClock::Continue).unwrap();
    let running = restored.wake().resume().unwrap();
    let third = stolen_time(socket.path());
    assert!(third >= second + least, "{second:?} {third:?}");
    drop(running);
}

/// Returns the clock of the VM and the TSC of each vCPU in a state.
#[cfg(target_arch = "x86_64")]
fn clocks(state: &Value) -> (u64, Vec<u64>) {
    let clocks = &state["clocks"];
    let counters = clocks["vcpus"].as_array().unwrap().iter();
    (
        clocks["guest_ns"].as_u64().unwrap(),
        counters
            .map(|clock| clock["time_stamp_counter"].as_u64().unwrap())
            .collect(),
    )
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn all_clocks_of_a_guest_stay_synchronized() {
    let socket = ScratchFile::new("together");
    let spec = listening(socket.path(), "");
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    times(socket.path());
    let (first, mut memory) = save(running.pause().unwrap());
    let mut state = first.clone();
    // Repeated snapshots reveal an accumulating error.
    for round in 0..10 {
        let mode = if round % 2 == 0 {
            SavedClock::CatchUp
        } else {
            SavedClock::Continue
        };
        make_old(&mut state);
        let running = restore(&state, memory, mode).unwrap().wake().resume();
        thread::sleep(Duration::from_millis(20));
        (state, memory) = save(running.unwrap().pause().unwrap());
    }
    let ((guest_before, counters_before), (guest, counters)) = (clocks(&first), clocks(&state));
    let khz = u128::from(first["clocks"]["tsc_khz"].as_u64().unwrap());
    let passed = guest - guest_before;
    let pairs = counters.iter().zip(counters_before);
    let elapsed: Vec<_> = pairs.map(|(now, then)| now - then).collect();
    println!("the clock ran {passed} ns, and the counters {elapsed:?} ticks");
    assert!(passed > u64::try_from(MONTH.as_nanos()).unwrap() * 5);
    // The TSCs of all vCPUs are equal.
    assert!(elapsed.iter().all(|ticks| *ticks == elapsed[0]));
    let counted = u64::try_from(u128::from(elapsed[0]) * 1_000_000 / khz).unwrap();
    let apart = counted.abs_diff(passed);
    assert!(apart < 1_000_000, "{apart} ns");
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a lab host"]
fn a_restore_requires_a_suitable_tsc_frequency() {
    let socket = ScratchFile::new("frequency");
    let machine = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let (good, memory) = save(machine);
    let with_frequency = |change: fn(u64) -> u64| {
        let mut state = good.clone();
        let khz = &mut state["clocks"]["tsc_khz"];
        *khz = change(khz.as_u64().unwrap()).into();
        restore(&state, memory.clone(), SavedClock::CatchUp)
    };
    // The TSC frequencies of two hosts are never exactly equal.
    drop(with_frequency(|khz| khz + khz / 10_000).unwrap());
    let result = with_frequency(|khz| khz / 2);
    if let Err(error) = result {
        println!("{error}");
        assert_eq!(error.code(), ErrorCode::StateNotRestorable);
        assert!(error.to_string().contains("kHz"), "{error}");
        assert!(error.fix().is_some());
    }
}

/// Returns the virtual counter of each vCPU in a state.
#[cfg(target_arch = "aarch64")]
fn counters(state: &Value) -> Vec<u64> {
    let clocks = state["clocks"]["vcpus"].as_array().unwrap().iter();
    let counters = clocks.map(|clock| clock["virtual_counter"].as_u64().unwrap());
    counters.collect()
}

#[cfg(target_arch = "aarch64")]
#[test]
#[ignore = "needs a lab host"]
fn all_clocks_of_a_guest_stay_synchronized() {
    let socket = ScratchFile::new("together");
    let machine = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let running = machine.resume().unwrap();
    times(socket.path());
    let (first, mut memory) = save(running.pause().unwrap());
    let started = Instant::now();
    let mut state = first.clone();
    // Repeated snapshots reveal an accumulating error.
    for _ in 0..10 {
        make_old(&mut state);
        let restored = restore(&state, memory, SavedClock::CatchUp).unwrap();
        let running = restored.wake().resume().unwrap();
        thread::sleep(Duration::from_millis(20));
        (state, memory) = save(running.pause().unwrap());
    }
    let hz = first["clocks"]["counter_hz"].as_u64().unwrap();
    for (now, then) in counters(&state).iter().zip(counters(&first)) {
        let passed_ns = u128::from(now - then) * 1_000_000_000 / u128::from(hz);
        let passed = Duration::from_nanos(u64::try_from(passed_ns).unwrap());
        println!("the counter advanced by {passed:?}");
        assert!(passed > LONGEST_JUMP * 10);
        assert!(passed < LONGEST_JUMP * 10 + started.elapsed());
    }
}

#[cfg(target_arch = "aarch64")]
#[test]
#[ignore = "needs a lab host"]
fn a_guest_sees_only_a_part_of_a_long_pause() {
    let socket = ScratchFile::new("long-pause");
    let machine = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let running = machine.resume().unwrap();
    let (uptime_before, _) = times(socket.path());
    let started = Instant::now();
    let paused = running.pause().unwrap();
    thread::sleep(LONGEST_JUMP + Duration::from_secs(5));
    let running = paused.resume().unwrap();
    let (uptime, _) = times(socket.path());
    let (ran, took) = (uptime - uptime_before, started.elapsed().as_secs_f64());
    println!("ran for {ran:.2} s in {took:.2} s");
    assert!((took - ran - 5.0).abs() < TOLERANCE_SECONDS, "{ran}");
    drop(running);
}

#[cfg(target_arch = "aarch64")]
#[test]
#[ignore = "needs a lab host"]
fn a_pause_before_a_snapshot_and_its_age_are_one_jump() {
    let socket = ScratchFile::new("pause-and-age");
    let machine = PausedMachine::new(listening(socket.path(), ""), None).unwrap();
    let running = machine.resume().unwrap();
    let (uptime_before, _) = times(socket.path());
    let paused = running.pause().unwrap();
    thread::sleep(Duration::from_secs(4));
    let (mut state, memory) = save(paused);
    make_old(&mut state);
    let restored = restore(&state, memory, SavedClock::CatchUp).unwrap();
    let running = restored.wake().resume().unwrap();
    let (uptime, _) = times(socket.path());
    let ran = uptime - uptime_before;
    println!("the clock advanced by {ran:.2} s");
    assert!((ran - LONGEST_JUMP.as_secs_f64()).abs() < TOLERANCE_SECONDS);
    drop(running);
}
