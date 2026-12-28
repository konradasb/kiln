//! Disks from a disk server that are added to a running guest.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_disk_protocol::{Client, DiskServer, KilnMessage, Pieces, ServerMessage, greet};
use kiln_error_codes::ErrorCode;
use kiln_spec::{DiskServerSpec, DiskSpec, MemoryLoad};
use kiln_vmm::{Action, DiskFiles, HotplugError, VmState};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with};

use crate::confined_vm::{ConfinedVm, PATIENCE, wait_for};
use crate::hotplug::{LIST_DISKS, NO_DISKS, disk_with, first_line, hotplug_spec, start};
use crate::snapshots::{Directory, restore};

/// The size of the disk.
const DISK_SIZE: u64 = 16 << 20;

/// The size of a piece.
const PIECE_SIZE: u64 = 4 << 10;

/// The position of a text that the guest reads neither for the partition table nor in advance.
const LATER: u64 = 8 << 20;

/// Reads the text at [`LATER`].
const READ_LATER: &str = "busybox dd if=/dev/vdb bs=4096 skip=2048 count=1 | busybox head -c 5";

/// Returns the spec of the disk, whose server listens at this path.
fn served(socket: &Path) -> DiskSpec {
    DiskSpec {
        id: Some("extra".to_owned()),
        read_only: true,
        server: Some(DiskServerSpec::new("data")),
        ..DiskSpec::new(socket)
    }
}

/// Adds the disk over a connection to its server.
fn add(vm: &ConfinedVm, disk: DiskSpec, connection: impl Into<File>) -> Result<(), HotplugError> {
    let directory = File::open(disk.path.parent().unwrap()).unwrap();
    let files = DiskFiles {
        image: connection.into().into(),
        server_directory: Some(directory.into()),
        overlay: None,
    };
    vm.call(move |vm| vm.add_disk(disk, files))
}

/// Serves a VM until it requests the piece at [`LATER`], which gets no answer.
fn serve_until_later(mut client: Client, image: &File, cache: &File) {
    client
        .greet(Pieces::new(DISK_SIZE, PIECE_SIZE).unwrap(), cache)
        .unwrap();
    while let Some(KilnMessage::Want(part)) = client.receive().unwrap() {
        if (part.position..part.position + part.size).contains(&LATER) {
            return;
        }
        let mut content = vec![0; usize::try_from(part.size).unwrap()];
        image.read_exact_at(&mut content, part.position).unwrap();
        cache.write_all_at(&content, part.position).unwrap();
        client.send(&ServerMessage::Ready(part), None).unwrap();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_served_disk_is_added_to_a_running_guest() {
    let files = Directory::new("served-hotplug");
    let image = File::open(disk_with(&files, "image", "FIRST")).unwrap();
    let image_writer = File::options()
        .write(true)
        .open(files.0.join("image"))
        .unwrap();
    image_writer.set_len(DISK_SIZE).unwrap();
    image_writer.write_all_at(b"LATER", LATER).unwrap();
    let cache = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(files.0.join("cache"))
        .unwrap();
    cache.set_len(DISK_SIZE).unwrap();
    let path = files.0.join("server");
    let server = DiskServer::listen(&path).unwrap();
    let server = thread::spawn(move || {
        serve_until_later(server.accept().unwrap(), &image, &cache);
        // The confined VM connects again, and repeats its request. The restored VM connects itself.
        let serve = |()| {
            let mut client = server.accept().unwrap();
            client.serve(&image, &cache, PIECE_SIZE).unwrap().len()
        };
        [(); 2].map(serve)
    });

    let (mut spec, socket) = hotplug_spec(&files);
    spec.memory.track_changes = true;
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let disk = served(&path);
    let connection = greet(&path, "data", PATIENCE).unwrap();
    add(&vm, disk, connection).unwrap();
    wait_for(&socket, &first_line("vdb"), "FIRST");
    wait_for(&socket, READ_LATER, "LATER");

    vm.call(|vm| vm.act(Action::Pause)).unwrap();
    let saved = Directory::new("served-hotplug-snapshot");
    let snapshot = saved.files();
    vm.call(|vm| vm.save(snapshot)).unwrap();
    vm.wait_for_snapshot();
    drop(vm);

    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    let vm = ConfinedVm::new(vm, ThreadKind::HotplugControl);
    let read = format!("echo 3 >/proc/sys/vm/drop_caches; {READ_LATER}");
    wait_for(&socket, &read, "LATER");
    vm.remove_disk("extra");
    // The removal closes the connection.
    let requests = server.join().unwrap();
    assert!(requests.iter().all(|count| *count > 0), "{requests:?}");
    wait_for(&socket, LIST_DISKS, NO_DISKS);
}

#[test]
#[ignore = "needs a lab host"]
fn a_silent_disk_server_does_not_block_a_running_vm() {
    let files = Directory::new("served-hotplug-silence");
    let path = files.0.join("server");
    let _server = DiskServer::listen(&path).unwrap();
    let (spec, socket) = hotplug_spec(&files);
    let vm = start(spec);
    wait_for(&socket, LIST_DISKS, NO_DISKS);
    let flags = SocketFlags::CLOEXEC | SocketFlags::NONBLOCK;
    let connection = socket_with(AddressFamily::UNIX, SocketType::SEQPACKET, flags, None).unwrap();
    connect(&connection, &SocketAddrUnix::new(&path).unwrap()).unwrap();
    let started = Instant::now();
    let refused = add(&vm, served(&path), connection).unwrap_err();
    // The timeout of the disk is one minute.
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    let refused = add(&vm, served(&path), File::open("/dev/null").unwrap()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    assert_eq!(vm.disks(), ["disk0"]);
    assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
}
