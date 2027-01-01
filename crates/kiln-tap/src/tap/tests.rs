use std::io::{Read as _, Write as _};
use std::iter;
use std::process::Command;

use kiln_test_process::in_own_process;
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
fn a_passed_device_must_have_the_required_flags() {
    let test = || {
        // Only this namespace contains the devices below.
        let _other = tap_in_new_namespace("kiln-other", 1500);
        // Each device has its own name, because the process of another test can keep a copy of a
        // closed file for a moment.
        let pass = |flags| {
            let name = requests::name_bytes(&format!("kiln-{flags:x}")).unwrap();
            let file = File::options().read(true).write(true).open(TUN).unwrap();
            requests::attach_with(&file, name, flags).unwrap();
            Tap::from_passed(file.into())
        };
        for flags in [
            libc::IFF_TAP | libc::IFF_NO_PI,
            libc::IFF_TUN | libc::IFF_NO_PI | libc::IFF_VNET_HDR,
        ] {
            let error = pass(flags).unwrap_err();
            assert!(matches!(error, TapError::WrongHeaders), "{error}");
        }
        let tap = pass(libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_VNET_HDR).unwrap();
        // The other program has opened the file in blocking mode.
        let mut queue = File::from(tap.queue(0).try_clone_to_owned().unwrap());
        let error = queue.read(&mut [0; 2048]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    };
    thread::spawn(test).join().unwrap();
}

#[test]
#[ignore = "needs root"]
fn queues_take_part_as_selected() {
    let test = || {
        let _other = tap_in_new_namespace("kiln-other", 1500);
        let (first, others) = Tap::create("kiln-queues", 3).unwrap().into_files();
        // The files come from a process that has already detached the other queues.
        let files = iter::once(first).chain(others).collect();
        let tap = Tap::from_files(files, 1500).unwrap();
        assert_eq!(tap.queue_count(), 3);
        let any_socket = socket(AddressFamily::INET, SocketType::DGRAM, None).unwrap();
        let name = requests::name_bytes("kiln-queues").unwrap();
        let attached = || match requests::read_queues(&any_socket, name) {
            InterfaceQueues::Several { attached } => attached,
            other => panic!("{other:?}"),
        };
        assert_eq!(attached(), 1);
        for count in [3, 1, 2] {
            tap.activate_queues(count).unwrap();
            assert_eq!(usize::try_from(attached()).unwrap(), count);
        }
        for invalid in [0, 4] {
            tap.activate_queues(invalid).unwrap_err();
        }
        assert_eq!(attached(), 2);

        let has_all = tap.set_offloads(ALL_OFFLOADS).is_ok();
        assert_eq!(tap.has_udp_segmentation(), has_all);
        tap.set_offloads(TUN_F_CSUM | TUN_F_TSO4).unwrap();
        // The kernel does not support segmentation without checksums.
        tap.set_offloads(TUN_F_TSO4).unwrap_err();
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

/// A command that another test starts could keep the device in use for a moment.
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
    in_own_process(|| thread::spawn(test).join().unwrap());
}

#[test]
#[ignore = "needs root"]
fn a_device_that_is_closed_soon_is_opened() {
    let test = || {
        // Only this namespace contains the device below.
        let _other = tap_in_new_namespace("kiln-other", 1500);
        let name = "kiln-closing";
        let arguments = ["tuntap", "add", name, "mode", "tap", "vnet_hdr"];
        let status = Command::new("ip").args(arguments).status();
        assert!(status.unwrap().success());
        let previous = Tap::open(name, 1).unwrap();
        let end = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(previous);
        });
        Tap::open(name, 1).unwrap();
        end.join().unwrap();
    };
    thread::spawn(test).join().unwrap();
}

#[test]
#[ignore = "needs root"]
fn the_first_failure_of_a_device_has_a_cause() {
    let test = || {
        // Only this namespace contains the devices below.
        let _other = tap_in_new_namespace("kiln-other", 1500);
        let ip = |arguments: &str| {
            let mut ip = Command::new("ip");
            assert!(ip.args(arguments.split(' ')).status().unwrap().success());
        };
        let tap = Tap::create("kiln-down", 1).unwrap();
        let mut queue = File::from(tap.queue(0).try_clone_to_owned().unwrap());
        assert_eq!(tap.first_failure(&io::ErrorKind::WouldBlock.into()), None);
        // The device is down at first.
        let error = queue.write(&[0; 72]).unwrap_err();
        assert_eq!(tap.first_failure(&error), Some("is down on the host"));
        assert_eq!(tap.first_failure(&error), None);

        let tap = Tap::create("kiln-removed", 1).unwrap();
        ip("link delete kiln-removed");
        let mut queue = File::from(tap.queue(0).try_clone_to_owned().unwrap());
        let error = queue.read(&mut [0; 2048]).unwrap_err();
        assert_eq!(tap.first_failure(&error), Some("was removed from the host"));
        assert_eq!(tap.first_failure(&error), None);
        queue.write(&[0; 72]).unwrap_err();
    };
    thread::spawn(test).join().unwrap();
}

#[test]
fn names_that_no_device_has_are_refused() {
    let too_long = "kiln-sixteen-byt";
    for name in ["", ".", "tap/0", "tap 0", "tap%d", too_long] {
        let error = Tap::open(name, 1).unwrap_err();
        assert!(matches!(error, TapError::InvalidName { .. }), "{error}");
    }
    for name in ["kiln-none", &too_long[1..]] {
        let error = Tap::open(name, 1).unwrap_err();
        assert!(matches!(error, TapError::NotFound { .. }), "{error}");
        assert_eq!(error.code(), ErrorCode::NoTap);
    }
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
