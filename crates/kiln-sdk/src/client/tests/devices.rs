//! Tests of the addition and removal of devices.

use kiln_unix_socket::MAX_PASSED_FILES;
use serde_json::json;

use super::hostile_process::answer_with;
use super::*;

#[test]
fn a_disk_can_be_added_and_removed() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let (image, overlay) = (socket(), socket());
    fs::write(&image, "image").unwrap();
    let disk = DiskSpec {
        overlay: Some(overlay.clone()),
        ..DiskSpec::new(&image)
    };
    let vm = client.add_disk("web", disk.clone()).unwrap();
    let added = &vm.spec.disks[0];
    assert_eq!(added.id.as_deref(), Some("disk0"));
    // The server writes the ID into the file for the writes of the guest.
    assert_eq!(fs::read(&overlay).unwrap(), b"disk0");
    assert_eq!(fs::read(&image).unwrap(), b"image");
    let other = DiskSpec {
        id: Some("disk0".to_owned()),
        overlay: Some(socket()),
        ..disk.clone()
    };
    let error = client.add_disk("web", other.clone()).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::DeviceExists));
    assert!(!other.overlay.unwrap().exists());
    let vm = client.add_disk("web", disk).unwrap();
    assert_eq!(vm.spec.disks[1].id.as_deref(), Some("disk1"));

    // The simulated VM does not read the file.
    let vm = client.use_merged_layer("web", "disk1", 1, &image).unwrap();
    assert_eq!(vm.spec.disks[1].layers, std::slice::from_ref(&image));
    let error = client.use_merged_layer("web", "disk1", 1, Path::new("/nothing"));
    let error = error.unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::OverlayNotUsable), "{error}");

    let merged = socket();
    let counts = client.merge_unlisted_layers("web", "disk1", &merged);
    let expected = LayerCounts {
        listed: 1,
        unlisted: 1,
    };
    assert_eq!(counts.unwrap(), expected);
    assert_eq!(fs::read(&merged).unwrap(), b"disk1");
    // An existing file is never overwritten, and no new one remains after an error.
    let error = client.merge_unlisted_layers("web", "disk1", &merged);
    assert_eq!(error.unwrap_err().code(), Some(ErrorCode::OverlayNotUsable));
    assert_eq!(fs::read(&merged).unwrap(), b"disk1");
    fs::remove_file(&merged).unwrap();
    let error = client.merge_unlisted_layers("web", "disk7", &merged);
    assert_eq!(error.unwrap_err().code(), Some(ErrorCode::DeviceNotFound));
    assert!(!merged.exists());

    client.remove_disk("web", "disk0").unwrap();
    client.wait_for_removal("web", "disk0", LONG).unwrap();
    let waited = client.wait_for_removal("web", "disk1", Duration::ZERO);
    assert!(matches!(waited, Err(Error::TimedOut)), "{waited:?}");
    let error = client.remove_disk("web", "disk0").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::DeviceNotFound));
    fs::remove_file(image).unwrap();
    fs::remove_file(overlay).unwrap();
}

#[test]
fn a_removal_reports_lost_writes() {
    let problem = Problem::new(
        ErrorCode::HostExhausted,
        "the overlay lacks the last writes",
    );
    let vm = json!({
        "name": "web", "state": "running", "process": { "id": 1 }, "spec": {},
        "lost_writes": { "data": problem },
    });
    let vm = vm.to_string();
    let size = vm.len();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {size}\r\n\r\n{vm}"
    );
    let (client, server) = answer_with(vec![answer.clone(), answer]);
    let error = client.wait_for_removal("web", "data", LONG).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::HostExhausted), "{error}");
    // This disk has no lost writes.
    client.wait_for_removal("web", "other", LONG).unwrap();
    server.join().unwrap();
}

#[test]
fn an_unusable_disk_is_reported_without_a_request() {
    // No server is running.
    let client = Client::new(socket());
    for (path, code) in [
        ("/nothing", ErrorCode::DiskNotOpened),
        ("/", ErrorCode::NotADisk),
    ] {
        let disk = DiskSpec {
            id: Some("data".to_owned()),
            ..DiskSpec::new(path)
        };
        let error = client.add_disk("web", disk).unwrap_err();
        assert_eq!(error.code(), Some(code), "{error}");
    }
    let served = DiskSpec {
        id: Some("data".to_owned()),
        server: Some(DiskServerSpec::new("debian")),
        ..DiskSpec::new("/nothing/disks.sock")
    };
    let error = client.add_disk("web", served).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::DiskNotServed), "{error}");
    let card = NetworkSpec {
        id: Some("lan".to_owned()),
        backend: NetworkBackend::User,
        ..NetworkSpec::default()
    };
    let error = client.add_network("web", card).unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
}

#[test]
fn a_disk_for_a_vm_that_does_not_exist_leaves_no_overlay() {
    let (image, overlay) = (socket(), socket());
    fs::write(&image, "image").unwrap();
    let disk = DiskSpec {
        id: Some("data".to_owned()),
        overlay: Some(overlay.clone()),
        ..DiskSpec::new(&image)
    };
    // No server is running.
    let error = Client::new(socket()).add_disk("web", disk).unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
    assert!(!overlay.exists());
    fs::remove_file(image).unwrap();
}

/// Accepts the next connection, and reads a part of its request.
fn accept_request(listener: &UnixListener) -> UnixStream {
    let (mut stream, _) = listener.accept().unwrap();
    assert_ne!(stream.read(&mut [0; 4096]).unwrap(), 0);
    stream
}

#[test]
fn a_refused_disk_keeps_the_new_overlay_of_another_request() {
    let refusal = json!({
        "type": "about:blank", "title": "No", "status": 404, "code": "KILN-E0302", "detail": "No",
    });
    let refusal = refusal.to_string();
    let head = format!("HTTP/1.1 404 X\r\nContent-Length: {}", refusal.len());
    let refusal = format!("{head}\r\n\r\n{refusal}");
    let (image, overlay) = (socket(), socket());
    fs::write(&image, "image").unwrap();
    let disk = DiskSpec {
        id: Some("data".to_owned()),
        overlay: Some(overlay.clone()),
        ..DiskSpec::new(&image)
    };
    for is_refused in [false, true] {
        let sockets = [socket(), socket()];
        let [first, second] = sockets.each_ref().map(|path| {
            let listener = UnixListener::bind(path).unwrap();
            let client = Client::new(path).with_timeout(Duration::from_secs(10));
            let disk = disk.clone();
            (listener, move || client.add_disk("web", disk))
        });
        let adding = thread::spawn(first.1);
        let mut connection = accept_request(&first.0);
        // The first request has created the overlay, and the second one has opened it.
        let adding_again = thread::spawn(second.1);
        let mut other_connection = accept_request(&second.0);
        connection.write_all(refusal.as_bytes()).unwrap();
        let error = adding.join().unwrap().unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::VmNotFound), "{error}");
        assert!(overlay.exists());
        if is_refused {
            other_connection.write_all(refusal.as_bytes()).unwrap();
        }
        // Without a response, the second VM may use the overlay.
        drop(other_connection);
        adding_again.join().unwrap().unwrap_err();
        assert_eq!(overlay.exists(), !is_refused);
        let _ = fs::remove_file(&overlay);
        for path in sockets {
            fs::remove_file(path).unwrap();
        }
    }
    fs::remove_file(image).unwrap();
}

/// The file systems of macOS refuse such a path.
#[cfg(target_os = "linux")]
#[test]
fn a_disk_that_no_request_can_describe_leaves_no_overlay() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let (mut image, overlay) = (socket(), socket());
    // JSON cannot contain this byte.
    image.as_mut_os_string().push(OsStr::from_bytes(b"\xff"));
    fs::write(&image, "image").unwrap();
    let disk = DiskSpec {
        id: Some("data".to_owned()),
        overlay: Some(overlay.clone()),
        ..DiskSpec::new(&image)
    };
    let error = Client::new(socket()).add_disk("web", disk).unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
    assert!(!overlay.exists());
    fs::remove_file(image).unwrap();
}

/// The limit of open files applies to a whole process, so the test repeats itself in a new one.
#[test]
fn an_overlay_that_cannot_be_opened_twice_is_removed() {
    const CHILD: &str = "KILN_TEST_WITH_FEW_FILES";
    if env::var_os(CHILD).is_none() {
        let name = "client::tests::an_overlay_that_cannot_be_opened_twice_is_removed";
        let status = process::Command::new("sh")
            .args(["-c", "ulimit -n 64 && exec \"$0\" --exact \"$1\""])
            .arg(env::current_exe().unwrap())
            .arg(name)
            .env(CHILD, "1")
            .status();
        assert!(status.unwrap().success());
        return;
    }
    let (image, overlay) = (socket(), socket());
    fs::write(&image, "image").unwrap();
    let disk = DiskSpec {
        overlay: Some(overlay.clone()),
        ..DiskSpec::new(&image)
    };
    let mut others: Vec<_> = iter::from_fn(|| fs::File::open("/dev/null").ok()).collect();
    // The image and the first file of the overlay can be opened, but not the second one.
    others.truncate(others.len() - 2);
    let error = open_disk(disk).unwrap_err();
    drop(others);
    assert!(matches!(error, Error::Overlay { .. }), "{error}");
    assert!(!overlay.exists());
    fs::remove_file(image).unwrap();
}

#[test]
fn an_open_network_can_be_added_and_removed() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let (mut guest, network) = UnixStream::pair().unwrap();
    let card = NetworkSpec {
        id: Some("lan".to_owned()),
        backend: NetworkBackend::User,
        ..NetworkSpec::default()
    };
    let request = AddNetwork {
        network: card,
        device: network.into(),
        other_queues: Vec::new(),
        mtu: 1500,
        rules: None,
        address: None,
        vhost: Vec::new(),
    };
    let vm = client.add_network_with_files("web", request).unwrap();
    assert_eq!(vm.spec.networks.len(), 1);
    let mut id = String::new();
    guest.read_to_string(&mut id).unwrap();
    assert_eq!(id, "lan");
    client.remove_network("web", "lan").unwrap();
    client.wait_for_removal("web", "lan", LONG).unwrap();
}

#[test]
fn a_network_with_too_many_queues_is_not_sent() {
    let file = OwnedFd::from(fs::File::open("/dev/null").unwrap());
    let queue = || file.try_clone().unwrap();
    let request = AddNetwork {
        network: NetworkSpec {
            id: Some("lan".to_owned()),
            ..NetworkSpec::default()
        },
        device: queue(),
        other_queues: iter::repeat_with(queue).take(MAX_PASSED_FILES).collect(),
        mtu: 1500,
        rules: None,
        address: None,
        vhost: Vec::new(),
    };
    // No server listens there, and the request is not sent.
    let error = Client::new("/none").add_network_with_files("web", request);
    let error = error.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
}

#[test]
fn a_shared_directory_can_be_added_and_removed() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let directory = std::env::temp_dir();
    let share = |read_only| ShareSpec {
        tag: None,
        path: directory.clone(),
        read_only,
        extended_attributes: false,
    };
    client.add_share("web", share(true)).unwrap();
    let vm = client.add_share("web", share(false)).unwrap();
    let tags = vm.spec.shares.iter().map(|share| share.tag.as_deref());
    assert!(tags.eq([Some("share0"), Some("share1")]));
    client.remove_share("web", "share0").unwrap();
    client
        .wait_for_share_removal("web", "share0", LONG)
        .unwrap();
    let remaining = client.wait_for_share_removal("web", "share1", Duration::ZERO);
    assert!(matches!(remaining, Err(Error::TimedOut)));

    // The access of the guest is in the flags of the directory.
    for read_only in [true, false] {
        let opened = open_share(share(read_only)).unwrap();
        let flags = fcntl_getfl(&opened.directory).unwrap();
        assert_eq!(flags.contains(OFlags::APPEND), !read_only);
    }
    let missing = ShareSpec {
        path: "/nothing".into(),
        ..share(true)
    };
    let error = client.add_share("web", missing).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::ShareNotServed), "{error}");
}

#[test]
#[cfg(target_os = "linux")]
fn a_vhost_user_device_can_be_added_and_removed() {
    use kiln_spec::{VhostUserSpec, VhostUserType};

    use crate::device_files::open_vhost_user;

    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let socket = std::env::temp_dir().join(format!("kiln-sdk-vhost-{}", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let _listener = UnixListener::bind(&socket).unwrap();
    let device = || VhostUserSpec::new(VhostUserType::Block, &socket);
    client.add_vhost_user("web", device()).unwrap();
    let vm = client.add_vhost_user("web", device()).unwrap();
    let ids = vm.spec.vhost_user.iter().map(|device| device.id.as_deref());
    assert!(ids.eq([Some("vhost0"), Some("vhost1")]));
    client.remove_vhost_user("web", "vhost0").unwrap();
    client.wait_for_removal("web", "vhost0", LONG).unwrap();
    let remaining = client.wait_for_removal("web", "vhost1", Duration::ZERO);
    assert!(matches!(remaining, Err(Error::TimedOut)));

    let opened = open_vhost_user(device()).unwrap();
    let flags = |file| fcntl_getfl(file).unwrap();
    assert!(flags(&opened.connection).contains(OFlags::NONBLOCK));
    assert!(flags(&opened.directory).contains(OFlags::PATH));
    std::fs::remove_file(&socket).unwrap();
    let error = client.add_vhost_user("web", device()).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::BackEndNotUsable), "{error}");
}

#[test]
fn a_pmem_device_can_be_added_and_removed() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let image = std::env::temp_dir().join(format!("kiln-sdk-pmem-{}", std::process::id()));
    std::fs::write(&image, "image").unwrap();
    let device = |read_only| PmemSpec {
        id: None,
        path: image.clone(),
        read_only,
        rate_limit: None,
    };
    client.add_pmem("web", device(true)).unwrap();
    let vm = client.add_pmem("web", device(false)).unwrap();
    let ids = vm.spec.pmem.iter().map(|device| device.id.as_deref());
    assert!(ids.eq([Some("pmem0"), Some("pmem1")]));
    client.remove_pmem("web", "pmem0").unwrap();
    client.wait_for_removal("web", "pmem0", LONG).unwrap();
    let remaining = client.wait_for_removal("web", "pmem1", Duration::ZERO);
    assert!(matches!(remaining, Err(Error::TimedOut)));

    for read_only in [true, false] {
        let opened = open_pmem(device(read_only)).unwrap();
        let access = fcntl_getfl(&opened.image).unwrap() & OFlags::RWMODE;
        assert_eq!(access == OFlags::RDONLY, read_only);
    }
    std::fs::remove_file(&image).unwrap();
    let error = client.add_pmem("web", device(true)).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::DiskNotOpened), "{error}");
}

#[test]
fn an_open_device_of_the_host_can_be_added_and_removed() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux")).unwrap();
    let (mut guest, device) = UnixStream::pair().unwrap();
    let (_, memory) = UnixStream::pair().unwrap();
    let host_device = HostDeviceSpec {
        id: Some("nic".to_owned()),
        address: "0000:ff:1f.7".parse().unwrap(),
    };
    let request = AddHostDevice {
        host_device: host_device.clone(),
        device: device.into(),
        memory: memory.into(),
        group: Some(3),
    };
    let vm = client.add_host_device_with_files("web", request).unwrap();
    assert_eq!(vm.spec.host_devices, std::slice::from_ref(&host_device));
    let mut id = String::new();
    guest.read_to_string(&mut id).unwrap();
    assert_eq!(id, "nic");
    client.remove_host_device("web", "nic").unwrap();
    client.wait_for_removal("web", "nic", LONG).unwrap();
    // No test host has a device at this address.
    let error = client.add_host_device("web", host_device).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::HostDeviceNotFound), "{error}");
}
