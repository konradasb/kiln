//! Tests with Kiln's API server and simulated VMs.

mod hostile_process;
mod migration;
#[cfg(feature = "tls")]
mod remote;
#[cfg(feature = "tls")]
mod token;

use std::collections::BTreeMap;
use std::io::{self, Read, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use std::{env, fs, iter, process};

use kiln_api::{
    AddHostDevice, AddNetwork, Change, DiskUpdate, Event, Feature, LayerCounts, MemoryUpdate,
    SavingState, Server, SimulatedService, SnapshotFormats, VmOrigin, VmState,
};
use kiln_error_codes::ErrorCode;
use kiln_spec::{
    BalloonOverrides, BalloonSpec, BootSpec, DiskServerSpec, DiskSpec, HostDeviceSpec,
    NetworkBackend, NetworkSpec, PmemSpec, ShareSpec, VmSpec,
};
use kiln_units::ByteSize;
use rustix::fs::{OFlags, fcntl_getfl};

use super::*;
use crate::device_files::{open_disk, open_pmem, open_share};
use crate::endpoint::Connection;
use crate::exchange::{Body, Framing};
use crate::timed_stream::{Limits, TimedStream};
use crate::{AgentError, Refusal, SnapshotDisks, SnapshotOptions, VsockError};

/// The time limit for a connection to a program in the guest.
const LONG: Duration = Duration::from_secs(5);

/// Returns a unique socket path.
pub(super) fn socket() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    env::temp_dir().join(format!("kiln-sdk-{}-{number}", process::id()))
}

/// Returns the version document of the test servers.
fn version() -> Version {
    Version::new("1.2.3", &[Feature::Pause], SnapshotFormats::default())
}

/// Kiln's API server in a thread, and a client for it.
pub(super) struct Served {
    pub(super) client: Client,
    /// Whether a snapshot is in progress.
    is_saving: Arc<AtomicBool>,
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Served {
    pub(super) fn start() -> Self {
        Self::with_snapshots(SavingState::Done)
    }

    /// Starts a server on which every snapshot reaches this state.
    fn with_snapshots(outcome: SavingState) -> Self {
        let socket = socket();
        let mut server = Server::bind(&socket, version()).unwrap();
        let is_over = Arc::new(AtomicBool::new(false));
        let is_over_there = Arc::clone(&is_over);
        let is_saving = Arc::new(AtomicBool::new(false));
        let is_saving_there = Arc::clone(&is_saving);
        let thread = thread::spawn(move || {
            let mut service = SimulatedService::default();
            while !is_over_there.load(Ordering::Relaxed) {
                server.serve(&mut service);
                if service.saving == SavingState::Writing {
                    service.saving = outcome;
                }
                let is_saving = service.saving == SavingState::Writing;
                is_saving_there.store(is_saving, Ordering::Relaxed);
                thread::sleep(Duration::from_micros(100));
            }
        });
        Self {
            client: Client::new(socket).with_timeout(Duration::from_secs(5)),
            is_saving,
            is_over,
            thread: Some(thread),
        }
    }

    /// Waits until a snapshot is in progress, or until none is.
    fn wait_for_snapshot(&self, is_saving: bool) {
        let deadline = Instant::now() + LONG;
        while self.is_saving.load(Ordering::Relaxed) != is_saving {
            assert!(Instant::now() < deadline, "is_saving is not {is_saving}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Cancels a snapshot of the VM `web` by `client`, and checks that no files remain.
    fn cancel_snapshot(&self, client: &Client) {
        let (cancellation, trigger) = io::pipe().unwrap();
        let client = client.clone().with_cancellation(cancellation);
        let directory = socket().with_extension("cancelled");
        let options = SnapshotOptions::default();
        thread::scope(|scope| {
            let saving = scope.spawn(|| client.create_snapshot("web", &directory, &options));
            self.wait_for_snapshot(true);
            drop(trigger);
            let saved = saving.join().unwrap();
            assert!(matches!(saved, Err(Error::Cancelled)), "{saved:?}");
        });
        assert!(!directory.exists());
        self.wait_for_snapshot(false);
        // The cancellation also applies to later requests, but not to those of other clients.
        let later = client.version();
        assert!(matches!(later, Err(Error::Cancelled)), "{later:?}");
        self.client.vm("web").unwrap();
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

pub(super) fn request(kernel: &str) -> CreateVm {
    let spec = VmSpec {
        name: Some("web".to_owned()),
        boot: BootSpec {
            kernel: Some(kernel.into()),
            ..BootSpec::default()
        },
        ..VmSpec::default()
    };
    CreateVm::new(spec)
}

#[test]
fn requests_change_the_vm_state() {
    let served = Served::start();
    let client = &served.client;
    assert_eq!(client.version().unwrap(), version());
    assert_eq!(client.vms().unwrap(), []);
    let vm = client.create(&request("/vmlinux")).unwrap();
    assert_eq!((&*vm.name, vm.state), ("web", VmState::Created));
    assert_eq!(
        VmOrigin::Spec(Box::new(vm.spec.clone())),
        request("/vmlinux").origin
    );
    assert_eq!(client.vm("web").unwrap(), vm);
    assert_eq!(client.vms().unwrap(), [vm]);
    assert_eq!(client.start("web").unwrap().state, VmState::Running);
    assert_eq!(client.pause("web").unwrap().state, VmState::Paused);
    assert_eq!(client.resume("web").unwrap().state, VmState::Running);
    assert_eq!(client.shut_down("web").unwrap().state, VmState::Stopped);
    assert_eq!(client.start("web").unwrap().state, VmState::Running);
    assert_eq!(client.stop("web").unwrap().state, VmState::Stopped);
    client.delete("web").unwrap();
    assert_eq!(client.vms().unwrap(), []);
}

/// Returns the request of a client with this trace context.
fn request_in_trace(context: &str) -> String {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let thread = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = vec![0; 4096];
        let count = stream.read(&mut request).unwrap();
        request.truncate(count);
        String::from_utf8(request).unwrap()
    });
    let client = Client::new(&socket).with_trace_context(context);
    // The server closes the connection without a response.
    client.version().unwrap_err();
    fs::remove_file(socket).unwrap();
    thread.join().unwrap()
}

#[test]
fn requests_belong_to_a_trace() {
    let span = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
    let request = request_in_trace(span);
    let header = format!("\r\ntraceparent: {span}\r\n");
    assert!(request.contains(&header), "{request}");
    let request = request_in_trace(&format!("{span}\r\nX: y"));
    assert!(!request.contains("traceparent"), "{request}");
}

#[test]
fn a_running_vm_can_be_resized() {
    let served = Served::start();
    let client = &served.client;
    let mut request = request("/vmlinux").started();
    let VmOrigin::Spec(spec) = &mut request.origin else {
        unreachable!("it is a new VM");
    };
    spec.balloon = Some(BalloonSpec::default());
    client.create(&request).unwrap();
    let size = ByteSize::from_mib(64);
    let update = UpdateVm {
        balloon: Some(BalloonOverrides { size: Some(size) }),
        memory: Some(MemoryUpdate { size: Some(size) }),
        disks: BTreeMap::from([(
            "disk0".to_owned(),
            DiskUpdate {
                size: Some(size),
                ..DiskUpdate::default()
            },
        )]),
        ..UpdateVm::default()
    };
    let vm = client.update("web", &update).unwrap();
    assert_eq!(vm.spec.balloon.unwrap().size, size);
    assert_eq!(vm.spec.memory.size, size);
    assert_eq!(vm.disks["disk0"].size, size);
    let balloon = client.balloon("web").unwrap();
    assert_eq!((balloon.size, balloon.actual_size), (size, size));
    assert_eq!(balloon.guest.unwrap().total, Some(vm.spec.memory.size));
    let reclaimed = client.reclaim_memory("web").unwrap();
    assert_eq!(reclaimed, ByteSize::from_mib(16));
    assert_eq!(client.metrics().unwrap(), "vms 1\n");
    let error = client.balloon("other").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
}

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

#[test]
fn a_problem_has_a_code_and_a_pointer() {
    let served = Served::start();
    let error = served.client.create(&request("vmlinux")).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::InvalidValue));
    let Error::Problem(problem) = error else {
        unreachable!("it has a code");
    };
    assert_eq!(problem.pointer.as_deref(), Some("/spec/boot/kernel"));
    // A name with special characters remains a single path segment.
    for name in [
        "other",
        "web/start",
        "a?b",
        "a b",
        "a HTTP/1.1\r\n\r\n",
        "ė",
        "..",
    ] {
        let error = served.client.vm(name).unwrap_err();
        assert_eq!(error.code(), Some(ErrorCode::VmNotFound), "{name}: {error}");
    }
}

#[test]
fn the_reason_for_the_refusal_of_a_large_request_is_reported() {
    let served = Served::start();
    let error = served.client.create(&request(&"a".repeat(2 << 20)));
    let error = error.unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::RequestTooLarge), "{error}");
}

#[test]
fn a_snapshot_is_a_private_directory() {
    let served = Served::start();
    let client = &served.client;
    let directory = socket().with_extension("snapshot");
    let options = SnapshotOptions::default();
    let save = |options: &SnapshotOptions| client.create_snapshot("web", &directory, options);
    let error = save(&options).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    assert!(!directory.exists());

    client.create(&request_with_disks().started()).unwrap();
    assert_eq!(save(&options).unwrap().kiln, "1.2.3");
    // The service wrote to the files that it received. They include the disk with a temporary
    // overlay, whose content would otherwise be lost.
    let content = |name: &str| fs::read_to_string(directory.join(name)).ok();
    let disks = || ["disk-disk0", "disk-disk1", "disk-disk2"].map(content);
    for name in ["state", "memory"] {
        assert_eq!(content(name).as_deref(), Some(name));
    }
    assert_eq!(disks(), [None, Some("disk1".to_owned()), None]);
    let error = save(&options).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::SnapshotNotWritten));
    assert_eq!(content("state").as_deref(), Some("state"));
    fs::remove_dir_all(&directory).unwrap();

    let options = SnapshotOptions {
        parent: Some("the parent".to_owned()),
        disks: SnapshotDisks::WithOverlay,
    };
    save(&options).unwrap();
    assert_eq!(content("changed-pages").as_deref(), Some("the parent"));
    let both = ["disk0", "disk1"].map(|id| Some(id.to_owned()));
    assert_eq!(disks()[..2], both);
    assert_eq!(disks()[2], None);
    fs::remove_dir_all(&directory).unwrap();

    let named = |id: &str| SnapshotOptions {
        disks: SnapshotDisks::Named(vec![id.to_owned()]),
        ..SnapshotOptions::default()
    };
    save(&named("disk0")).unwrap();
    assert_eq!(disks()[..2], both);
    fs::remove_dir_all(&directory).unwrap();
    // The first disk has no overlay, and the second one does not exist.
    for id in ["disk2", "disk3"] {
        let error = save(&named(id)).unwrap_err();
        assert!(error.to_string().contains(id), "{error}");
        assert!(!directory.exists());
    }
}

#[test]
fn a_snapshot_can_be_streamed() {
    let served = Served::start();
    served
        .client
        .create(&request_with_disks().started())
        .unwrap();
    let (mut reader, writer) = io::pipe().unwrap();
    let options = SnapshotOptions::default();
    let stream = |output| served.client.stream_snapshot("web", output, &options);
    assert_eq!(stream(writer).unwrap().kiln, "1.2.3");
    let mut sent = String::new();
    reader.read_to_string(&mut sent).unwrap();
    assert_eq!(sent, "stream of {\"disk1\"}");
}

#[test]
fn a_dump_is_a_new_private_file() {
    let served = Served::start();
    let client = &served.client;
    let path = socket().with_extension("core");
    let error = client.create_dump("web", &path).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    assert!(!path.exists());
    client.create(&request_with_disks().started()).unwrap();
    client.create_dump("web", &path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "dump");
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // An existing file is never overwritten.
    let error = client.create_dump("web", &path).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::SnapshotNotWritten));
    assert_eq!(fs::read_to_string(&path).unwrap(), "dump");
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_cancelled_snapshot_leaves_no_files() {
    let served = Served::with_snapshots(SavingState::Writing);
    let vm = request_with_disks().started();
    served.client.create(&vm).unwrap();
    served.cancel_snapshot(&served.client);
}

/// Returns the request for a VM with a persistent overlay, a temporary overlay, and a disk without
/// an overlay.
fn request_with_disks() -> CreateVm {
    let disk = |overlay: Option<&str>, temporary: Option<&str>| DiskSpec {
        overlay: overlay.map(Into::into),
        temporary_overlay: temporary.map(Into::into),
        ..DiskSpec::new("/disk")
    };
    let mut spec = VmSpec {
        name: Some("web".to_owned()),
        disks: vec![
            disk(Some("/kept"), None),
            disk(None, Some("/tmp")),
            disk(None, None),
        ],
        ..VmSpec::default()
    };
    spec.name_devices();
    CreateVm::new(spec)
}

/// Returns the error of a client that receives `answer`.
fn error_for(answer: &'static [u8]) -> Error {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let thread = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut bytes = [0; 1024];
        assert_ne!(stream.read(&mut bytes).unwrap(), 0);
        stream.write_all(answer).unwrap();
        // Waits until the client closes the connection.
        if answer.is_empty() {
            assert_eq!(stream.read(&mut bytes).unwrap(), 0);
        }
    });
    // The timeout is generous for a busy host. The case without a response does not wait for it.
    let patience = match answer {
        [] => Duration::from_millis(50),
        _ => Duration::from_secs(10),
    };
    let error = Client::new(&socket).with_timeout(patience).vms();
    let error = error.unwrap_err();
    thread.join().unwrap();
    fs::remove_file(socket).unwrap();
    error
}

#[test]
fn connection_errors_are_distinguished() {
    let error = Client::new(socket()).vms().unwrap_err();
    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
    let error = error_for(b"");
    assert!(matches!(error, Error::TimedOut), "{error}");
    let error = error_for(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{");
    assert!(matches!(error, Error::Interrupted(_)), "{error}");
    let error = error_for(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
    assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
}

/// macOS refuses a connection if the accept queue is full.
#[test]
#[cfg(target_os = "linux")]
fn the_limits_apply_to_a_busy_process() {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    let _waiting = UnixStream::connect(&socket).unwrap();
    let client = Client::new(&socket).with_timeout(Duration::from_millis(50));
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::TimedOut), "{error}");
    let (cancellation, trigger) = io::pipe().unwrap();
    drop(trigger);
    let client = Client::new(&socket).with_cancellation(cancellation);
    let error = client.vms().unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
    fs::remove_file(socket).unwrap();
}

#[test]
fn events_end_with_the_vm() {
    let served = Served::start();
    let client = &served.client;
    let error = client.events("web", None).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut events = client.events("web", None).unwrap();
    let first = events.next().unwrap().unwrap();
    assert_eq!(first.change, Change::Created);
    client.start("web").unwrap();
    assert_eq!(events.next().unwrap().unwrap().change, Change::Started);
    let mut later = client.events("web", Some(first.id)).unwrap();
    assert_eq!(later.next().unwrap().unwrap().change, Change::Started);
    client.delete("web").unwrap();
    let last = events.next().unwrap().unwrap().change;
    assert!(matches!(last, Change::Stopped { .. }), "{last:?}");
    assert!(events.next().is_none());
}

/// Returns the events that a client reads from `stream`.
fn events_in(stream: Vec<u8>) -> Vec<Result<Event, Error>> {
    let (client, mut server) = UnixStream::pair().unwrap();
    let sending = thread::spawn(move || {
        // The write fails if the client has already stopped reading.
        let _ = server.write_all(&stream);
    });
    let client = Connection::Socket(TimedStream::new(client, Limits::default()));
    let events = Events::new(Body::new(client, Framing::Connection))
        .take(3)
        .collect();
    sending.join().unwrap();
    events
}

#[test]
fn unknown_events_are_accepted_and_invalid_ones_refused() {
    let known = r#"{"id":1,"time":"t","type":"paused"}"#;
    let new = r#"{"id":2,"time":"t","type":"on-fire","where":"cpu"}"#;
    let stream = format!(": hello\nretry: 5\n\nid: 1\ndata: {known}\n\ndata:{new}\n\ndata: {{");
    let events: Result<Vec<_>, _> = events_in(stream.into_bytes()).into_iter().collect();
    let changes: Vec<_> = events
        .unwrap()
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(changes, [Change::Paused, Change::Unknown]);
    for nonsense in [b"data: {}\n\n".to_vec(), vec![b'x'; 2 << 20]] {
        let first = events_in(nonsense).into_iter().next().unwrap();
        assert!(matches!(first, Err(Error::InvalidResponse(_))), "{first:?}");
    }
}

#[test]
fn a_console_carries_input_and_output() {
    let served = Served::start();
    let client = &served.client;
    let error = client.console("web").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut console = client.console("web").unwrap();
    let mut printed = String::new();
    // The service closes the connection after this output.
    console.read_to_string(&mut printed).unwrap();
    assert_eq!(printed, "hello ");
}

#[test]
fn a_debugger_receives_replies() {
    let served = Served::start();
    let client = &served.client;
    let error = client.debugger("web").unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    client.create(&request("/vmlinux")).unwrap();
    let mut debugger = client.debugger("web").unwrap();
    let mut replies = String::new();
    // The service closes the connection after this output.
    debugger.read_to_string(&mut replies).unwrap();
    assert_eq!(replies, "+");
}

/// Returns a request for a VM with a vsock device.
fn request_with_vsock() -> CreateVm {
    let mut create = request("/vmlinux").started();
    if let VmOrigin::Spec(spec) = &mut create.origin {
        spec.vsock = Some(serde_json::from_str(r#"{ "cid": 3 }"#).unwrap());
    }
    create
}

/// Connects to an open port and to a closed one of a VM with a vsock device.
fn connect_to_ports(client: &Client) {
    let mut program = client.connect_to_guest("web", 1024, LONG).unwrap();
    program.write_all(b"hello").unwrap();
    program.shutdown(Shutdown::Write).unwrap();
    let mut echo = String::new();
    program.read_to_string(&mut echo).unwrap();
    assert_eq!(echo, "hello");
    let error = client.connect_to_guest("web", 1, Duration::from_secs(1));
    let error = error.unwrap_err();
    let reason = Refusal::PortClosed;
    assert!(
        matches!(&error, VsockError::Refused { port: 1, reason: actual } if *actual == reason),
        "{error}"
    );
}

#[test]
fn programs_in_the_guest_are_reachable_over_the_api() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request_with_vsock()).unwrap();
    connect_to_ports(client);
}

#[test]
fn a_vsock_connection_requires_a_vsock_device() {
    let served = Served::start();
    let client = &served.client;
    client.create(&request("/vmlinux").started()).unwrap();
    let error = client.guest_agent("web").wait_until_ready().unwrap_err();
    let AgentError::NotReached(VsockError::NotRequested(error)) = error else {
        panic!("{error}");
    };
    assert_eq!(error.code(), Some(ErrorCode::NoVsock));
}
