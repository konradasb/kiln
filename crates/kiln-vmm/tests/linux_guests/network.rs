//! A TCP connection between Linux and the host over a network card.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

use kiln_net::{Tap, TapError};
use kiln_spec::NetworkSpec;

use crate::machine::{run_script, spec_with_root};
use crate::network_namespace::{MTU, enter_with_tap};

/// The number of bytes in each direction.
const SIZE: usize = 64 << 20;

/// Returns all data from the host. The second connection lasts until the host has received
/// everything, because the end of the guest discards data in transit.
const SCRIPT: &str = "busybox ifconfig eth0 10.200.0.2 netmask 255.255.255.0 up; \
    busybox ifconfig eth0; \
    busybox nc 10.200.0.1 5000 -e busybox cat; \
    busybox nc 10.200.0.1 5000 </dev/null; \
    busybox ifconfig eth0; \
    busybox mount -t sysfs sys /sys; cd /sys/class/net/eth0; \
    echo MERGEABLE $(busybox cut -c 16 device/features); cd statistics; \
    echo FRAMES $(($(cat rx_bytes) / $(cat rx_packets))) $(($(cat tx_bytes) / $(cat tx_packets))) \
    BYTES";

#[test]
#[ignore = "needs a lab host"]
fn linux_returns_all_data_over_tcp() {
    enter_with_tap("tap0", "10.200.0.1/24");
    let listener = TcpListener::bind("10.200.0.1:5000").unwrap();
    let mut spec = spec_with_root();
    spec.networks.push(NetworkSpec {
        tap: Some("tap0".to_owned()),
        mac: Some("02:00:00:00:00:01".parse().unwrap()),
        ..NetworkSpec::default()
    });

    let sent: Arc<Vec<u8>> = Arc::new((0..=250).cycle().take(SIZE).collect());
    let expected = Arc::clone(&sent);
    let (sender, result) = channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut writer = stream.try_clone().unwrap();
        let writing = thread::spawn(move || {
            writer.write_all(&sent).unwrap();
            writer.shutdown(Shutdown::Write).unwrap();
        });
        let mut received = Vec::with_capacity(SIZE);
        stream.read_to_end(&mut received).unwrap();
        writing.join().unwrap();
        sender.send(received).unwrap();
        // Closes the connection that the guest waits for.
        drop(listener.accept().unwrap());
    });
    let output = run_script(spec, SCRIPT);
    for expected in ["02:00:00:00:00:01", &format!("MTU:{MTU}")] {
        assert!(output.contains(expected), "no {expected} in:\n{output}");
    }
    let received = result.recv_timeout(Duration::from_secs(1));
    assert!(received.is_ok(), "the guest did not send all:\n{output}");
    let received = received.unwrap();
    assert_eq!(received.len(), SIZE, "{output}");
    assert!(received == *expected, "wrong data");

    // TCP segments are far larger than the MTU, and one can fill several receive buffers of Linux.
    assert!(output.contains("MERGEABLE 1"), "{output}");
    let sizes = output.lines().find_map(|line| line.strip_prefix("FRAMES "));
    let sizes = sizes.unwrap().split_whitespace();
    let sizes: Vec<u64> = sizes.map_while(|size| size.parse().ok()).collect();
    assert_eq!(sizes.len(), 2, "{output}");
    assert!(sizes.iter().all(|size| *size > 8192), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_tap_device_can_be_opened_while_a_new_process_closes_its_copy() {
    enter_with_tap("tap0", "10.200.0.1/24");
    let tap = Tap::open("tap0", 1).unwrap();
    // This simulates a newly forked process.
    let copy = tap.queue(0).try_clone_to_owned().unwrap();
    drop(tap);
    let holder = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        drop(copy);
    });
    Tap::open("tap0", 1).unwrap();
    holder.join().unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_new_tap_device_does_not_replace_an_existing_one() {
    enter_with_tap("tap0", "10.200.0.1/24");
    let error = Tap::create("tap0", 1).unwrap_err();
    assert!(matches!(error, TapError::InUse { .. }), "{error}");
    Tap::create("tap1", 1).unwrap();
}
