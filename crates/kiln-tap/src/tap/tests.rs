use std::process::Command;

use rustix::thread::{UnshareFlags, unshare_unsafe};

use super::*;

/// Moves this thread to a new network namespace, and creates a tap device there.
#[expect(unsafe_code, reason = "a thread leaves the network of the others")]
fn tap_in_new_namespace(name: &str, mtu: u16) -> Tap {
    // SAFETY: Only the network of this thread changes. Files, which would be unsafe, stay
    // shared.
    unsafe { unshare_unsafe(UnshareFlags::NEWNET) }.unwrap();
    let tap = Tap::create(name, 1).unwrap();
    let any_socket = socket(AddressFamily::INET, SocketType::DGRAM, None).unwrap();
    requests::set_mtu(&any_socket, requests::name_bytes(name).unwrap(), mtu).unwrap();
    tap
}

#[test]
#[ignore = "needs root"]
fn the_mtu_of_a_passed_device_is_not_that_of_another_one() {
    let test = || {
        let tap = tap_in_new_namespace("kiln-passed", 1400);
        let passed_mtu = || {
            let file = tap.queue(0).try_clone_to_owned().unwrap();
            Tap::from_passed(file).unwrap().mtu()
        };
        assert_eq!(passed_mtu(), 1400);
        let _other = tap_in_new_namespace("kiln-passed", 1300);
        assert_eq!(passed_mtu(), ETHERNET_MTU);
    };
    thread::spawn(test).join().unwrap();
}

#[test]
#[ignore = "needs root"]
fn a_trial_detects_a_device_with_several_queues() {
    let test = || {
        let _one = tap_in_new_namespace("kiln-one", 1500);
        let _several = Tap::create("kiln-several", 2).unwrap();
        let open = |name, queue_count| {
            let bytes = requests::name_bytes(name).unwrap();
            open_by_trial(name, bytes, queue_count).map(|(_, has_several)| has_several)
        };
        assert!(open("kiln-several", 1).unwrap());
        assert!(open("kiln-several", 2).unwrap());
        // The device has one queue, which is attached to the file of `_one`.
        let error = open("kiln-one", 1).unwrap_err();
        assert!(matches!(error, TapError::InUse { .. }), "{error}");
        let error = open("kiln-one", 2).unwrap_err();
        assert!(matches!(error, TapError::OneQueue { .. }), "{error}");
    };
    thread::spawn(test).join().unwrap();
}

#[test]
#[ignore = "needs root"]
fn a_device_has_a_link_while_it_is_in_use() {
    let test = || {
        // Only this namespace contains the devices below.
        let _other = tap_in_new_namespace("kiln-other", 1500);
        let ip = |arguments: &str| {
            let mut ip = Command::new("ip");
            assert!(ip.args(arguments.split(' ')).status().unwrap().success());
        };
        let name = "kiln-link";
        ip(&format!("tuntap add {name} mode tap vnet_hdr multi_queue"));
        ip(&format!("link set {name} up"));
        let any_socket = socket(AddressFamily::INET, SocketType::DGRAM, None).unwrap();
        let bytes = requests::name_bytes(name).unwrap();
        assert!(!requests::has_link(&any_socket, bytes));
        let tap = Tap::open(name, 2).unwrap();
        assert!(requests::has_link(&any_socket, bytes));
        // The check of the number of queues or that of the link detects the other user.
        let error = Tap::open(name, 1).unwrap_err();
        assert!(matches!(error, TapError::InUse { .. }), "{error}");
        // A driver with one queue detaches the other one.
        tap.activate_queues(1).unwrap();
        assert!(requests::has_link(&any_socket, bytes));
        drop(tap);
        assert!(!requests::has_link(&any_socket, bytes));
        Tap::open(name, 1).unwrap();
    };
    thread::spawn(test).join().unwrap();
}

#[test]
fn names_that_no_device_has_are_refused() {
    for name in ["", ".", "tap/0", "tap 0", "tap%d", "a-name-that-is-long"] {
        let error = Tap::open(name, 1).unwrap_err();
        assert!(matches!(error, TapError::InvalidName { .. }), "{error}");
    }
    let error = Tap::open("kiln-none", 1).unwrap_err();
    assert!(matches!(error, TapError::NotFound { .. }), "{error}");
    assert_eq!(error.code(), ErrorCode::NoTap);
}

#[test]
fn a_file_that_is_no_tap_device_is_refused() {
    let error = Tap::from_passed(File::open("/dev/null").unwrap().into()).unwrap_err();
    assert!(matches!(error, TapError::NotATap(_)), "{error}");
}

#[test]
fn a_refusal_of_the_host_names_its_cause() {
    let name = "tap0".to_owned();
    let cause = || io::Error::from(io::ErrorKind::PermissionDenied);
    let errors = [
        TapError::Open(cause()),
        TapError::Attach {
            name: name.clone(),
            source: cause(),
        },
        TapError::SetUp {
            name,
            source: cause(),
        },
    ];
    for error in errors {
        let text = error.to_string();
        assert!(text.ends_with(": permission denied"), "{text}");
    }
}
