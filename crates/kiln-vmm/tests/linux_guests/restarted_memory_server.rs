//! Guests whose memory server ends and is started again while memory is missing.

use std::fs::{self, File};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_memory_protocol::{Client, KilnMessage, MemoryIdentity, MemoryServer};
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{DeadlineAction, DeadlineSpec, MemoryLoad, SavedMemory};
use kiln_vmm::{Action, PauseProgress, StopReason, Vm, VmState};

use crate::lazy_restore::{SUM, paused_with_file, vm_with_file, wait_until_stopped};
use crate::memory_server::{from_server, is_restoring};
use crate::overlays::{READ, empty_disk, serving, write};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, restore, save_paused};
use crate::vsock::ask;

/// The number of requests that a server answers before it ends. The guest has 40 MiB of data, and
/// thus needs more pieces than all these servers provide.
const ANSWERS: usize = 6;

/// The time between two servers.
const ABSENCE: Duration = Duration::from_millis(300);

/// The time between two servers that exceeds the usual time limit for a pause of the vCPUs, 5 s.
const LONG_ABSENCE: Duration = Duration::from_secs(7);

/// The time limit for the stop of a VM after a loss of memory. The pager waits longer, and then the
/// guest could read zeros.
const STOP_LIMIT: Duration = Duration::from_secs(8);

/// The time limit for a server where no test expects it to expire.
const PATIENCE: Duration = Duration::from_secs(15);

/// A snapshot of a guest with a file, and the paths that its restore needs.
struct Saved {
    /// The vsock device of the guest.
    socket: ScratchFile,
    /// The second disk of the guest.
    _disk: ScratchFile,
    /// The overlay of this disk, if it has one.
    _overlay: Option<ScratchFile>,
    /// The socket of the memory server.
    memory_socket: ScratchFile,
    /// The snapshot.
    directory: Directory,
    /// The checksum of the file.
    sum: String,
}

impl Saved {
    fn new(name: &str) -> Self {
        let file = |kind: &str| ScratchFile::new(&format!("{name}-{kind}"));
        let (socket, disk) = (file("socket"), file("disk"));
        fs::write(disk.path(), vec![0; 1 << 20]).unwrap();
        let (mut vm, sum) = vm_with_file(socket.path(), disk.path());
        Self {
            socket,
            _disk: disk,
            _overlay: None,
            memory_socket: file("memory"),
            directory: save_paused(&mut vm, name),
            sum,
        }
    }

    /// Does the same with an overlay for the second disk.
    fn with_overlay(name: &str) -> Self {
        let file = |kind: &str| ScratchFile::new(&format!("{name}-{kind}"));
        let (socket, overlay) = (file("socket"), file("overlay"));
        let disk = empty_disk(&format!("{name}-disk"));
        let spec = serving(disk.path(), overlay.path(), socket.path());
        let (mut vm, sum) = paused_with_file(spec, socket.path());
        Self {
            socket,
            _disk: disk,
            _overlay: Some(overlay),
            memory_socket: file("memory"),
            directory: save_paused(&mut vm, name),
            sum,
        }
    }

    /// Returns the content of the memory.
    fn memory(&self) -> File {
        File::open(self.directory.0.join(MEMORY_FILE)).unwrap()
    }

    /// Returns the origin of the memory, with a time limit that does not expire in a test.
    fn origin(&self) -> SavedMemory {
        SavedMemory {
            timeout_ms: NonZeroU32::new(PATIENCE.as_millis().try_into().unwrap()),
            ..from_server(self.memory_socket.path(), MemoryLoad::Lazy)
        }
    }

    /// Serves the memory in another thread. The server ends at the first request after the returned
    /// flag is set.
    fn serve(&self) -> (JoinHandle<Vec<KilnMessage>>, Arc<AtomicBool>) {
        let memory = self.memory();
        let server = listen(self.memory_socket.path());
        let must_end = Arc::new(AtomicBool::new(false));
        let of_thread = Arc::clone(&must_end);
        let thread = thread::spawn(move || {
            let mut client = server.accept().unwrap();
            let can_answer = || !of_thread.load(Ordering::Relaxed);
            client.serve_while(can_answer, &memory).unwrap()
        });
        (thread, must_end)
    }
}

/// Lets a restored guest continue, and returns once its vCPUs have run.
///
/// KVM accesses some of the guest memory itself when a vCPU enters the guest for the first time. A
/// signal cannot interrupt a vCPU that waits for this memory.
fn resume_and_run(vm: &mut Vm, saved: &Saved) {
    vm.act(Action::Resume).unwrap();
    // Linux updates these statistics on each vCPU before the read returns.
    let output = ask(saved.socket.path(), "cat /proc/sys/vm/stat_refresh");
    assert_eq!(output, "\nexit 0\n");
}

/// Fails if no memory is missing. A host kernel without support for withheld memory loads all of it
/// before the restore returns. The VM then never connects to the next server, and a test that waits
/// for the end of this server would not end.
fn check_restoring(vm: &Vm) {
    assert!(is_restoring(vm), "no memory is missing");
}

/// Answers the first requests of a VM.
fn serve_first(client: &mut Client, memory: &File) {
    let mut answers = 0..ANSWERS;
    let can_answer = || answers.next().is_some();
    client.serve_while(can_answer, memory).unwrap();
}

/// Listens at the path of an earlier server, whose socket is still in place.
fn listen(path: &Path) -> MemoryServer {
    let _ = fs::remove_file(path);
    MemoryServer::listen(path).unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_survives_restarts_of_its_server() {
    let saved = Saved::new("restarts");
    let (memory, path) = (saved.memory(), saved.memory_socket.path().to_owned());
    let first = listen(&path);
    let servers = thread::spawn(move || {
        let mut client = first.accept().unwrap();
        serve_first(&mut client, &memory);
        drop((client, first));
        thread::sleep(ABSENCE);
        let second = listen(&path);
        let mut client = second.accept().unwrap();
        serve_first(&mut client, &memory);
        drop((client, second));
        thread::sleep(ABSENCE);
        let mut client = listen(&path).accept().unwrap();
        client.serve(&memory).unwrap()
    });
    let mut vm = restore(&saved.directory, saved.origin());
    check_restoring(&vm);
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(saved.socket.path(), SUM), saved.sum);
    // A snapshot loads the rest of the memory.
    vm.act(Action::Pause).unwrap();
    let again = save_paused(&mut vm, "restarts-again");
    drop(vm);
    let said = servers.join().unwrap();
    assert!(
        matches!(said.first(), Some(KilnMessage::Present { .. })),
        "{said:?}"
    );
    assert_eq!(said.last(), Some(&KilnMessage::Complete {}));
    let mut vm = restore(&again, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(saved.socket.path(), SUM), saved.sum);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_be_paused_and_stopped_without_its_server() {
    let saved = Saved::new("absent");
    let (first, must_end) = saved.serve();
    let mut vm = restore(&saved.directory, saved.origin());
    resume_and_run(&mut vm, &saved);
    must_end.store(true, Ordering::Relaxed);
    // The guest reads its file, and thus waits for memory.
    let path = saved.socket.path().to_owned();
    let sum = thread::spawn(move || ask(&path, SUM));
    first.join().unwrap();
    thread::sleep(ABSENCE);
    let second = thread::scope(|scope| {
        let second = scope.spawn(|| {
            thread::sleep(LONG_ABSENCE);
            saved.serve().0
        });
        let started = Instant::now();
        vm.act(Action::Pause).unwrap();
        assert_eq!(vm.state(), VmState::Paused);
        // KVM on aarch64 cannot interrupt a vCPU that waits for memory, so the pause takes until
        // the return of the server.
        if cfg!(target_arch = "x86_64") {
            assert!(started.elapsed() < LONG_ABSENCE / 2);
            assert!(is_restoring(&vm));
        }
        second.join().unwrap()
    });
    vm.act(Action::Resume).unwrap();
    assert_eq!(sum.join().unwrap(), saved.sum);
    drop(vm);
    second.join().unwrap();

    let (server, must_end) = saved.serve();
    let mut vm = restore(&saved.directory, saved.origin());
    resume_and_run(&mut vm, &saved);
    must_end.store(true, Ordering::Relaxed);
    // This command gets no response, so the test does not wait for one.
    let path = saved.socket.path().to_owned();
    thread::spawn(move || ask(&path, SUM));
    server.join().unwrap();
    let started = Instant::now();
    vm.kill();
    assert_eq!(vm.state(), VmState::Stopped);
    drop(vm);
    // A device that waits for memory can delay the end until the time limit.
    assert!(started.elapsed() < 2 * PATIENCE);
}

/// Returns the progress of a pause, and checks that the caller did not wait for the server.
fn progress_of_pause(vm: &mut Vm) -> PauseProgress {
    let started = Instant::now();
    let progress = vm.begin_pause();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    progress
}

/// Restores a VM whose guest reads its file, and thus waits for memory that no server provides.
fn vm_without_server(saved: &Saved) -> (Vm, JoinHandle<String>) {
    let (server, must_end) = saved.serve();
    let mut vm = restore(&saved.directory, saved.origin());
    resume_and_run(&mut vm, saved);
    must_end.store(true, Ordering::Relaxed);
    let path = saved.socket.path().to_owned();
    let sum = thread::spawn(move || ask(&path, SUM));
    server.join().unwrap();
    thread::sleep(ABSENCE);
    (vm, sum)
}

#[test]
#[ignore = "needs a lab host"]
fn a_begun_pause_does_not_wait_for_the_server() {
    let saved = Saved::new("begun");
    let (mut vm, sum) = vm_without_server(&saved);
    check_restoring(&vm);
    let first = progress_of_pause(&mut vm);
    println!("without a server: {first:?}");
    assert_eq!(vm.state(), VmState::Running);
    // KVM on x86_64 can interrupt a vCPU that waits for memory.
    if cfg!(target_arch = "x86_64") {
        assert_eq!(first, PauseProgress::Complete);
    }
    for _ in 0..100 {
        assert_eq!(progress_of_pause(&mut vm), first);
        vm.take_events();
        thread::sleep(Duration::from_millis(5));
    }
    let (server, _) = saved.serve();
    let started = Instant::now();
    while progress_of_pause(&mut vm) == PauseProgress::Waiting {
        assert!(started.elapsed() < PATIENCE, "the pause is not complete");
        thread::sleep(Duration::from_millis(5));
    }
    // An operation that does not use the pause lets the guest continue.
    vm.end_unused_pause();
    assert_eq!(vm.state(), VmState::Running);
    assert_eq!(sum.join().unwrap(), saved.sum);
    // Another operation uses the pause.
    while progress_of_pause(&mut vm) == PauseProgress::Waiting {
        thread::sleep(Duration::from_millis(5));
    }
    vm.act(Action::Pause).unwrap();
    vm.end_unused_pause();
    assert_eq!(vm.state(), VmState::Paused);
    vm.act(Action::Resume).unwrap();
    assert_eq!(ask(saved.socket.path(), SUM), saved.sum);
    drop(vm);
    server.join().unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_be_killed_during_a_begun_pause() {
    let saved = Saved::new("begun-kill");
    // This command gets no response, so the test does not wait for one.
    let (mut vm, _) = vm_without_server(&saved);
    let progress = progress_of_pause(&mut vm);
    println!("without a server: {progress:?}");
    let started = Instant::now();
    vm.kill();
    assert_eq!(vm.state(), VmState::Stopped);
    assert_eq!(vm.begin_pause(), PauseProgress::Complete);
    drop(vm);
    // A device that waits for memory can delay the end until the time limit.
    assert!(started.elapsed() < 2 * PATIENCE);
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_killed_without_its_server_keeps_its_data_and_starts_again() {
    let saved = Saved::with_overlay("killed");
    let (server, must_end) = saved.serve();
    let mut vm = restore(&saved.directory, saved.origin());
    vm.act(Action::Resume).unwrap();
    let written = ask(saved.socket.path(), &write("written"));
    assert!(written.ends_with("exit 0\n"), "{written}");
    must_end.store(true, Ordering::Relaxed);
    // These commands get no response, so the test does not wait for one. They occupy both vCPUs, so
    // the vCPU that boots the next guest is waiting for memory. On aarch64, it remains blocked.
    let path = saved.socket.path().to_owned();
    thread::spawn(move || ask(&path, &format!("{SUM} & {SUM}")));
    server.join().unwrap();
    thread::sleep(ABSENCE);
    kill_in_time(&mut vm);
    vm.act(Action::Start).unwrap();
    assert_eq!(ask(saved.socket.path(), READ), "written\nexit 0\n");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_whose_devices_wait_for_memory_can_be_killed_and_started_again() {
    let saved = Saved::with_overlay("waiting");
    let (server, must_end) = saved.serve();
    let mut vm = restore(&saved.directory, saved.origin());
    must_end.store(true, Ordering::Relaxed);
    // The vsock device writes the request for a connection to a buffer of the guest, which is
    // missing. The command gets no response, so the test does not wait for one.
    let path = saved.socket.path().to_owned();
    thread::spawn(move || ask(&path, "true"));
    server.join().unwrap();
    thread::sleep(ABSENCE);
    check_restoring(&vm);
    kill_in_time(&mut vm);
    vm.act(Action::Start).unwrap();
    assert_eq!(
        ask(saved.socket.path(), "echo booted"),
        "booted\n\nexit 0\n"
    );
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_its_server_stops_at_its_deadline() {
    let saved = Saved::new("deadline");
    // This command gets no response, so the test does not wait for one.
    let (mut vm, _) = vm_without_server(&saved);
    let soon = NonZeroU64::new(1).unwrap();
    vm.change_deadline(DeadlineSpec::new(soon, DeadlineAction::Stop))
        .unwrap();
    thread::sleep(Duration::from_millis(10));
    vm.take_events();
    assert_eq!(vm.stop_cause().unwrap().reason, StopReason::Deadline);
    vm.change_deadline(DeadlineSpec::default()).unwrap();
    vm.act(Action::Start).unwrap();
}

/// KVM waits for all running vCPUs when it starts to log their writes, and these wait for memory.
///
/// Linux lets only a process wait for missing memory, if it can. The server therefore ends while
/// the vCPUs access the first pages, for which they wait themselves.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_begins_without_the_memory_server() {
    let saved = Saved::new("unserved");
    let (memory, server) = (saved.memory(), listen(saved.memory_socket.path()));
    let server = thread::spawn(move || serve_first(&mut server.accept().unwrap(), &memory));
    let mut vm = restore(&saved.directory, saved.origin());
    vm.act(Action::Resume).unwrap();
    server.join().unwrap();
    thread::sleep(ABSENCE);
    check_restoring(&vm);
    let target = Directory::new("unserved-again");
    let started = Instant::now();
    vm.save(target.files()).unwrap();
    let elapsed = started.elapsed();
    println!("the start of the snapshot took {elapsed:?}");
    assert_eq!(vm.state(), VmState::Running);
    // KVM on aarch64 cannot interrupt a vCPU that waits for memory.
    if cfg!(target_arch = "x86_64") {
        assert!(elapsed < LONG_ABSENCE / 2, "{elapsed:?}");
        check_restoring(&vm);
    }
    kill_in_time(&mut vm);
}

/// Kills a VM, and checks that this did not take until the time limit of the server.
fn kill_in_time(vm: &mut Vm) {
    let started = Instant::now();
    vm.kill();
    let elapsed = started.elapsed();
    println!("the end took {elapsed:?}");
    assert_eq!(vm.state(), VmState::Stopped);
    assert!(elapsed < PATIENCE, "{elapsed:?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_restarted_server_must_return_in_time_with_the_same_memory() {
    let saved = Saved::new("other");
    for (returns, expected) in [(false, "has not returned"), (true, "instead of")] {
        let (memory, path) = (saved.memory(), saved.memory_socket.path().to_owned());
        let first = listen(&path);
        let servers = thread::spawn(move || {
            let mut client = first.accept().unwrap();
            serve_first(&mut client, &memory);
            drop((client, first));
            if returns {
                let mut client = listen(&path).accept().unwrap();
                let other = MemoryIdentity {
                    memory_bytes: memory.metadata().unwrap().len(),
                    identity: "other".to_owned(),
                };
                client.greet_as(other).unwrap();
                while client.receive().is_ok_and(|message| message.is_some()) {}
            }
        });
        let origin = from_server(saved.memory_socket.path(), MemoryLoad::Lazy);
        let mut vm = restore(&saved.directory, origin);
        let started = Instant::now();
        // The VM can stop before the guest runs, because devices also access the memory.
        if vm.act(Action::Resume).is_ok() {
            wait_until_stopped(&mut vm);
        }
        assert!(started.elapsed() < STOP_LIMIT, "{:?}", started.elapsed());
        let stop = vm.stop_cause().unwrap();
        assert_eq!(stop.reason, StopReason::Failed);
        let error = stop.error.as_ref().unwrap();
        assert_eq!(error.code(), ErrorCode::MemoryNotServed, "{error}");
        assert!(error.to_string().contains(expected), "{error}");
        servers.join().unwrap();
    }
}
