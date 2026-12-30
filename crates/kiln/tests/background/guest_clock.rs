//! Tests of the wall clock of a guest after a gap. On aarch64, the guest agent corrects it.

use std::ops::RangeInclusive;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_lab_files::wait_until;

use crate::user::{AGENT, User};

/// A time without execution. The uptime of an aarch64 guest includes only 10 s of it.
const GAP: Duration = Duration::from_secs(16);

/// The largest difference that is not an error of the clock. The guest reports whole seconds.
const TOLERANCE_S: u64 = 2;

/// Returns the minimum and maximum number of seconds by which the wall clock of a guest is behind
/// that of the host. They differ by the duration of the command, which can be long on a busy host.
fn seconds_behind(user: &User, name: &str) -> RangeInclusive<u64> {
    let host = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let before = host().as_secs();
    let guest = user.kiln(&["exec", name, "--", "busybox", "date", "+%s"]);
    let after = host().as_secs();
    let guest = guest.trim().parse::<u64>().unwrap();
    before.saturating_sub(guest)..=after.saturating_sub(guest)
}

#[test]
#[ignore = "needs a lab host"]
fn the_clock_is_correct_after_a_long_pause() {
    let user = User::new();
    user.run_script(&["run", "--detach", "--vsock=cid=5"], "web", AGENT);
    assert!(*seconds_behind(&user, "web").start() <= TOLERANCE_S);
    user.kiln(&["pause", "web"]);
    thread::sleep(GAP);
    user.kiln(&["resume", "web"]);
    wait_until("the time of the host", || {
        *seconds_behind(&user, "web").start() <= TOLERANCE_S
    });
}

/// The user has requested a restore that the guest does not notice.
#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_can_keep_its_own_time() {
    let user = User::new();
    user.run_script(&["run", "--detach", "--vsock=cid=5"], "web", AGENT);
    assert!(*seconds_behind(&user, "web").start() <= TOLERANCE_S);
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["rm", "--force", "web"]);
    thread::sleep(GAP);
    user.kiln(&["snapshot", "restore", "--clock=continue", snapshot]);
    // The agent compares the clocks every 5 s.
    thread::sleep(Duration::from_secs(11));
    let behind = seconds_behind(&user, "web");
    assert!(*behind.end() >= GAP.as_secs() - 1, "{behind:?} s");
}
