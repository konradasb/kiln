//! Devices with rate limits.
//!
//! A rate limit is never exceeded, so the minimum duration of a transfer is exact. The maximum is
//! approximate, because the host also runs other tests.

use std::io::{Write, copy, sink};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_spec::{DiskSpec, NetworkSpec, RateLimitSpec, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, Limited};

use crate::machine::spec_with_root;
use crate::network_namespace::enter_with_tap;
use crate::overlays::start;
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// The size of each write.
const SIZE: ByteSize = ByteSize::from_mib(24);

/// Returns a limit of this number of MiB/s, with a burst of 1 MiB.
fn mebibytes(per_second: u32) -> RateLimitSpec {
    RateLimitSpec {
        bandwidth: Some(ByteSize::from_mib(per_second)),
        bandwidth_burst: Some(ByteSize::from_mib(1)),
        ..RateLimitSpec::default()
    }
}

/// Returns a VM that runs commands, with this number of empty disks after the root disk.
fn spec_with_disks(files: &Directory, disks: usize) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    for number in 0..disks {
        let path = files.0.join(format!("scratch-{number}"));
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(SIZE.as_u64()).unwrap();
        spec.disks.push(DiskSpec::new(path));
    }
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Checks that the elapsed time is at least this duration, and not much longer.
#[track_caller]
fn assert_took(started: Instant, expected: Duration) {
    let taken = started.elapsed();
    let longest = expected * 2 + Duration::from_secs(1);
    assert!(taken >= expected, "{taken:?} is less than {expected:?}");
    assert!(taken < longest, "{taken:?} is far more than {expected:?}");
}

/// Runs a command that must succeed.
#[track_caller]
fn run(socket: &Path, command: &str) {
    let output = ask(socket, command);
    assert!(output.ends_with("\nexit 0\n"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn disks_respect_their_own_limit_and_that_of_their_group() {
    let files = Directory::new("limited-disks");
    let (mut spec, socket) = spec_with_disks(&files, 4);
    spec.disks[1].rate_limit = Some(mebibytes(20));
    spec.disks[2].rate_limit = Some(RateLimitSpec {
        operations: Some(500),
        operations_burst: Some(1),
        ..RateLimitSpec::default()
    });
    spec.rate_limits.insert("pair".to_owned(), mebibytes(40));
    for disk in &mut spec.disks[3..] {
        disk.rate_limit_group = Some("pair".to_owned());
    }
    let _vm = start(spec);
    ask(&socket, "true");

    // 23 MiB after the burst. The guest does not wait for the last MiB.
    let started = Instant::now();
    run(
        &socket,
        "busybox dd if=/dev/zero of=/dev/vdb bs=1M count=24 oflag=direct 2>&1",
    );
    assert_took(started, Duration::from_millis(1100));

    let started = Instant::now();
    run(
        &socket,
        "busybox dd if=/dev/vdc of=/dev/null bs=512 count=500 iflag=direct 2>&1",
    );
    assert_took(started, Duration::from_millis(990));

    // 48 MiB in total, written by one process for each disk.
    let started = Instant::now();
    let copy = |disk| format!("busybox dd if=/dev/{disk} of=/dev/null bs=1M iflag=direct 2>&1");
    run(&socket, &format!("{} & {}; wait", copy("vdd"), copy("vde")));
    assert_took(started, Duration::from_millis(1120));
}

#[test]
#[ignore = "needs a lab host"]
fn delayed_requests_do_not_delay_a_snapshot() {
    let files = Directory::new("limited-saved");
    let (mut spec, socket) = spec_with_disks(&files, 1);
    // The first write takes three seconds.
    spec.disks[1].rate_limit = Some(mebibytes(8));
    let mut vm = start(spec);
    ask(&socket, "true");
    let started = Instant::now();
    ask(
        &socket,
        "(busybox dd if=/dev/zero of=/dev/vdb bs=1M count=24 oflag=direct; \
         echo ENDED $? >/tmp/end) </dev/null >/dev/null 2>&1 &",
    );
    thread::sleep(Duration::from_millis(200));
    let paused = Instant::now();
    vm.act(Action::Pause).unwrap();
    drop(save_paused(&mut vm, "limited-snapshot"));
    vm.act(Action::Resume).unwrap();
    assert!(
        paused.elapsed() < Duration::from_secs(2),
        "{:?}",
        paused.elapsed()
    );
    while !ask(&socket, "cat /tmp/end 2>/dev/null; true").contains("ENDED 0") {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the requests do not end"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(started.elapsed() >= Duration::from_millis(2700));
}

#[test]
#[ignore = "needs a lab host"]
fn a_limit_changes_while_the_guest_writes() {
    let files = Directory::new("changed-limits");
    let (mut spec, socket) = spec_with_disks(&files, 1);
    // At this rate, the write would take five minutes.
    let slow = RateLimitSpec {
        bandwidth: Some(ByteSize::from_kib(80)),
        ..RateLimitSpec::default()
    };
    spec.rate_limits.insert("all".to_owned(), slow);
    spec.disks[1].rate_limit_group = Some("all".to_owned());
    let mut vm = start(spec);
    ask(&socket, "true");
    let write = "busybox dd if=/dev/zero of=/dev/vdb bs=1M count=24 oflag=direct 2>&1";
    let started = Instant::now();
    let writer = thread::spawn({
        let socket = socket.clone();
        move || run(&socket, write)
    });
    thread::sleep(Duration::from_millis(300));
    let group = Limited::Group("all".to_owned());
    vm.change_limit(&group, RateLimitSpec::default()).unwrap();
    writer.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));

    // A disk without a limit receives one, which is also in the spec.
    let id = vm.spec().disks[1].id.clone().unwrap();
    let disk = Limited::Disk(id);
    vm.change_limit(&disk, mebibytes(20)).unwrap();
    assert_eq!(vm.spec().disks[1].rate_limit, Some(mebibytes(20)));
    let started = Instant::now();
    run(&socket, write);
    assert_took(started, Duration::from_millis(1100));

    let error = vm.change_limit(&Limited::Group("al".to_owned()), slow);
    assert!(error.unwrap_err().to_string().contains("existing: `all`"));
    let nothing = RateLimitSpec {
        operations: Some(0),
        ..slow
    };
    assert!(vm.change_limit(&disk, nothing).is_err());
    assert_eq!(vm.spec().disks[1].rate_limit, Some(mebibytes(20)));
}

#[test]
#[ignore = "needs a lab host"]
fn a_network_has_a_limit_for_each_direction() {
    enter_with_tap("tap0", "10.200.0.1/24");
    let files = Directory::new("limited-network");
    let (mut spec, socket) = spec_with_disks(&files, 0);
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        receive_rate_limit: Some(mebibytes(40)),
        send_rate_limit: Some(mebibytes(20)),
        ..NetworkSpec::default()
    });
    let _vm = start(spec);
    ask(
        &socket,
        "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up",
    );
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    ask(
        &socket,
        "(busybox head -c 25165824 /dev/zero | busybox nc 10.200.0.1 5000) >/dev/null 2>&1 &",
    );
    let mut stream = listener.accept().unwrap().0;
    let started = Instant::now();
    let count = copy(&mut stream, &mut sink()).unwrap();
    assert_eq!(count, SIZE.as_u64());
    assert_took(started, Duration::from_millis(1000));

    // Only the guest knows when all data has arrived. The last frame can start before its tokens
    // are available.
    let sender = thread::spawn(move || {
        let mut stream = listener.accept().unwrap().0;
        let started = Instant::now();
        let bytes = vec![0; usize::try_from(SIZE.as_u64()).unwrap()];
        stream.write_all(&bytes).unwrap();
        started
    });
    let count = ask(&socket, "busybox nc 10.200.0.1 5000 | busybox wc -c");
    assert_took(sender.join().unwrap(), Duration::from_millis(490));
    assert_eq!(count.lines().next(), Some(&*SIZE.as_u64().to_string()));
}
