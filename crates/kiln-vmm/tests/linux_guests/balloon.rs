//! Guests that return memory to the host.

use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::{KilnMessage, PIECE_SIZE, ServerMessage};
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{BalloonSpec, MemoryLoad, SerialOutput, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, BalloonState, GuestResourceError, NewSizes, Vm};

use crate::machine::spec_with_root;
use crate::memory_server::{from_server, is_restoring, serve};
use crate::overlays::start;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The time limit for a request to the guest.
const DEADLINE: Duration = Duration::from_secs(60);

/// Fills a file in the guest memory with this number of random bytes, and prints the checksum. The
/// guest has space for about 100 MiB.
pub(crate) fn fill(socket: &Path, size: ByteSize) -> String {
    let count = size.as_u64() >> 20;
    let fill = format!("busybox dd if=/dev/urandom of=/tmp/file bs=1M count={count} 2>/dev/null");
    let output = ask(socket, &format!("{fill}; busybox md5sum /tmp/file"));
    assert!(output.ends_with("\nexit 0\n"), "{output}");
    output.split(' ').next().unwrap().to_owned()
}

/// Returns a VM with 256 MiB of memory and this balloon, whose guest runs commands.
pub(crate) fn spec_with_balloon(
    files: &Directory,
    balloon: Option<BalloonSpec>,
) -> (VmSpec, PathBuf) {
    let socket = files.0.join("socket");
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(256);
    spec.balloon = balloon;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    (spec, socket)
}

/// Sets the target size of the balloon.
fn set_target(vm: &mut Vm, size: ByteSize) -> Result<(), GuestResourceError> {
    vm.resize(NewSizes {
        balloon: Some(size),
        ..NewSizes::default()
    })
}

/// Waits until the balloon has its target size and the guest has reported statistics.
#[track_caller]
fn wait_for_size(vm: &Vm, size: ByteSize) -> BalloonState {
    let started = Instant::now();
    loop {
        let state = vm.balloon_state().unwrap();
        if state.size == size && state.statistics.is_some() {
            return state;
        }
        assert!(started.elapsed() < DEADLINE, "{state:?}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Returns the size of the memory in a snapshot without holes.
pub(crate) fn size_on_disk(snapshot: &Directory) -> ByteSize {
    let memory = std::fs::metadata(snapshot.0.join(MEMORY_FILE)).unwrap();
    ByteSize::from_bytes(memory.blocks() * 512)
}

#[test]
#[ignore = "needs a lab host"]
fn a_balloon_reaches_its_target_size() {
    let files = Directory::new("balloon-size");
    let size = ByteSize::from_mib(64);
    let balloon = BalloonSpec {
        size,
        ..BalloonSpec::default()
    };
    let (spec, socket) = spec_with_balloon(&files, Some(balloon));
    let mut vm = start(spec);
    let first = wait_for_size(&vm, size).statistics.unwrap();
    assert!(first.available.unwrap() <= ByteSize::from_mib(192));
    assert!(first.free.unwrap() < first.total.unwrap());

    set_target(&mut vm, ByteSize::from_mib(128)).unwrap();
    let second = wait_for_size(&vm, ByteSize::from_mib(128));
    let second = second.statistics.unwrap();
    assert!(second.available.unwrap() <= ByteSize::from_mib(128));

    let refused = set_target(&mut vm, ByteSize::from_mib(256)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
    assert_eq!(vm.spec().balloon.unwrap().size, ByteSize::from_mib(128));

    // The target size also applies after a reboot.
    vm.kill();
    assert_eq!(vm.balloon_state().unwrap().size, ByteSize::ZERO);
    vm.act(Action::Start).unwrap();
    wait_for_size(&vm, ByteSize::from_mib(128));
    set_target(&mut vm, ByteSize::ZERO).unwrap();
    let third = wait_for_size(&vm, ByteSize::ZERO).statistics.unwrap();
    assert!(third.available.unwrap() > ByteSize::from_mib(160));
    fill(&socket, ByteSize::from_mib(80));
}

#[test]
#[ignore = "needs a lab host"]
fn the_balloon_of_a_restored_guest_works() {
    let files = Directory::new("balloon-restored");
    let (spec, socket) = spec_with_balloon(&files, Some(BalloonSpec::default()));
    let mut vm = start(spec);
    set_target(&mut vm, ByteSize::from_mib(64)).unwrap();
    wait_for_size(&vm, ByteSize::from_mib(64));
    vm.act(Action::Pause).unwrap();
    let first = save_paused(&mut vm, "balloon-first");
    // The guest is notified when it resumes.
    set_target(&mut vm, ByteSize::from_mib(32)).unwrap();
    assert_eq!(vm.balloon_state().unwrap().statistics, None);
    let second = save_paused(&mut vm, "balloon-second");
    drop(vm);
    for (saved, size) in [(&first, 64), (&second, 32)] {
        let mut vm = restore(saved, MemoryLoad::Eager);
        let state = vm.balloon_state().unwrap();
        assert_eq!(state.target, ByteSize::from_mib(size));
        assert_eq!(state.size, ByteSize::from_mib(64));
        vm.act(Action::Resume).unwrap();
        wait_for_size(&vm, ByteSize::from_mib(size));
        set_target(&mut vm, ByteSize::from_mib(16)).unwrap();
        wait_for_size(&vm, ByteSize::from_mib(16));
        fill(&socket, ByteSize::from_mib(80));
        vm.kill();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn free_guest_memory_is_returned_to_the_host() {
    let files = Directory::new("balloon-reports");
    let (spec, socket) = spec_with_balloon(&files, Some(BalloonSpec::default()));
    let mut vm = start(spec);
    let mut used = |name: &str| {
        vm.act(Action::Pause).unwrap();
        let used = size_on_disk(&save_paused(&mut vm, name));
        vm.act(Action::Resume).unwrap();
        used
    };
    fill(&socket, ByteSize::from_mib(80));
    let before = used("balloon-before");
    assert!(before > ByteSize::from_mib(80));
    ask(&socket, "rm /tmp/file");
    // Linux waits two seconds for more free pages, and does not report small blocks. The time until
    // these merge varies, so half of the file is sufficient.
    let started = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(500));
        let after = used("balloon-after");
        println!("{before} before, {after} after {:?}", started.elapsed());
        if before.checked_sub(after) > Some(ByteSize::from_mib(40)) {
            break;
        }
        assert!(started.elapsed() < DEADLINE);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_balloon_works_while_memory_is_missing() {
    let files = Directory::new("balloon-lazy");
    let (spec, socket) = spec_with_balloon(&files, Some(BalloonSpec::default()));
    let mut vm = start(spec);
    let sum = fill(&socket, ByteSize::from_mib(45));
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "balloon-missing");
    drop(vm);

    // The server is slow, so much of the memory is still missing while the balloon grows.
    let memory = File::open(saved.0.join(MEMORY_FILE)).unwrap();
    let memory_socket = files.0.join("memory");
    let server = serve(&memory_socket, move |mut client| {
        client.greet().unwrap();
        let mut id = 0;
        while let Some(message) = client.receive().unwrap() {
            let KilnMessage::Want(part) = message else {
                continue;
            };
            thread::sleep(Duration::from_millis(20));
            id += 1;
            let position = part.position - part.position % PIECE_SIZE;
            let provide = ServerMessage::Provide {
                id,
                position,
                size: PIECE_SIZE,
                offset: position,
            };
            if client.send(&provide, Some(&memory)).is_err() {
                break;
            }
        }
    });
    let mut vm = restore(&saved, from_server(&memory_socket, MemoryLoad::Lazy));
    vm.act(Action::Resume).unwrap();
    // Some of the returned memory was never loaded, and the guest uses all of it again.
    for _ in 0..2 {
        set_target(&mut vm, ByteSize::from_mib(100)).unwrap();
        wait_for_size(&vm, ByteSize::from_mib(100));
        assert!(is_restoring(&vm));
        set_target(&mut vm, ByteSize::ZERO).unwrap();
        wait_for_size(&vm, ByteSize::ZERO);
        let copy = "busybox cp /tmp/file /tmp/copy && busybox md5sum </tmp/copy; rm /tmp/copy";
        let copied = ask(&socket, copy);
        assert_eq!(copied.split(' ').next(), Some(&*sum), "{copied}");
    }
    drop(vm);
    server.join().unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_a_balloon_refuses_a_target_size() {
    let files = Directory::new("balloon-none");
    let (spec, _) = spec_with_balloon(&files, None);
    let mut vm = Vm::new(spec, None).unwrap();
    let refused = vm.balloon_state().unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NoBalloon);
    let refused = set_target(&mut vm, ByteSize::ZERO).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NoBalloon);
    vm.act(Action::Start).unwrap();
    let refused = vm.reclaim_free_memory().unwrap_err();
    assert_eq!(refused.code(), ErrorCode::NoBalloon);
}
