//! Forks of running VMs.
//!
//! The forking thread has the same seccomp filter as in a real process, and so have all threads of
//! the children.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::fs::File;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, pipe};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::{Confinement, ThreadKind};
use kiln_error_codes::ErrorCode;
use kiln_snapshot::MEMORY_FILE;
use kiln_spec::{MemoryLoad, SavedClock, VmSpec, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{
    Action, Child, ChildVsock, ConsoleFiles, ConsoleOutput, GuestCid, SavedVm, SnapshotFiles, Vm,
    VmState,
};
use rustix::process::{
    Pid, Resource, Rlimit, WaitOptions, WaitStatus, getrlimit, setrlimit, waitpid,
};

use crate::huge_pages::mapping;
use crate::identity::{listening, look, wait_for_reseeding};
use crate::lazy_restore::wait_until_stopped;
use crate::machine::{spec, spec_with_root};
use crate::memory_server::{from_server, is_restoring, serve};
use crate::own_process::{fork, has_run_alone};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// Counts in the guest, and reads the disk periodically.
const COUNT: &str = "i=0; while true; do echo COUNT $i; i=$((i + 1)); \
                     busybox md5sum /bin/busybox >/dev/null; busybox usleep 2000; done";

/// The output of a guest, by line.
pub(crate) struct Console(BufReader<PipeReader>);

impl Console {
    /// Returns a console, and the files for the output of a guest.
    pub(crate) fn new() -> (Self, ConsoleFiles) {
        let (console, writer) = Self::with_writer();
        (console, output_to(writer))
    }

    /// Returns a console, and the file for the output of a guest.
    fn with_writer() -> (Self, OwnedFd) {
        let (reader, writer) = pipe().unwrap();
        (Self(BufReader::new(reader)), writer.into())
    }

    /// Waits for the next line with this prefix. Returns the rest of the line.
    pub(crate) fn after(&mut self, start: &str) -> String {
        loop {
            let mut line = String::new();
            assert_ne!(
                self.0.read_line(&mut line).unwrap(),
                0,
                "the guest has stopped"
            );
            if let Some(rest) = line.trim_end().strip_prefix(start) {
                return rest.to_owned();
            }
        }
    }

    /// Waits for the next number of the guest.
    fn count(&mut self) -> u32 {
        let count = self.after("COUNT ");
        let number = count.parse();
        assert!(number.is_ok(), "{count:?} is not a number");
        number.unwrap()
    }

    /// Checks that a guest continues at approximately this number, and counts without gaps.
    fn goes_on_from(&mut self, count: u32) {
        let first = self.count();
        assert!(
            (count..count + 100).contains(&first),
            "{first} after {count}"
        );
        for expected in first + 1..first + 20 {
            assert_eq!(self.count(), expected);
        }
    }
}

/// Returns the files of a console without input.
fn output_to(file: OwnedFd) -> ConsoleFiles {
    ConsoleFiles {
        input: None,
        output: ConsoleOutput::file(File::from(file), None).unwrap(),
        end_key: None,
        written: None,
    }
}

/// Returns the files of a console without output.
pub(crate) fn no_console() -> ConsoleFiles {
    output_to(File::create("/dev/null").unwrap().into())
}

/// A guest with two vCPUs that counts.
pub(crate) fn counting_spec() -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.memory.size = ByteSize::from_mib(128);
    spec.lifecycle.forkable = true;
    // After a fork, Linux reports new random numbers, possibly in the middle of a line of the
    // guest.
    spec.boot.extra_arguments = Some(format!("quiet init=/bin/sh -- -c \"{COUNT}\""));
    spec
}

/// Runs a VM until the other end of `end` is closed. The process has no other thread that could
/// process its events.
fn run_until_closed(vm: &mut Vm, end: OwnedFd) -> u8 {
    vm.act(Action::Resume).unwrap();
    File::from(end).read_to_end(&mut Vec::new()).unwrap();
    vm.take_events();
    let state = vm.state();
    vm.kill();
    u8::from(state != VmState::Running)
}

/// Returns a child that runs until its end is closed.
pub(crate) fn child(name: &str, console: ConsoleFiles, end: OwnedFd) -> Child<'static> {
    Child {
        name: name.to_owned(),
        console: Some(console),
        on_stop: None,
        networks: Vec::new(),
        vsock: None,
        overlays: Vec::new(),
        metadata: None,
        files: vec![end],
        run: Box::new(|vm, mut files| run_until_closed(&mut vm.unwrap(), files.pop().unwrap())),
    }
}

/// Confines this thread like the control thread of a VM process.
pub(crate) fn confine(vm: &Vm) {
    let confinement = Confinement::with_host_sockets(ThreadKind::ForkingControl).unwrap();
    vm.confine(&confinement).unwrap();
}

/// Closes the ends of the children, and checks their exit codes. This thread is not allowed to wait
/// for processes, so another one waits.
pub(crate) fn end(children: Vec<Pid>, writer: PipeWriter) {
    drop(writer);
    for child in children {
        let (_, status) = waitpid(Some(child), WaitOptions::empty()).unwrap().unwrap();
        assert_eq!(WaitStatus::exit_status(status), Some(0), "{status:?}");
    }
}

/// Returns the number of files and mappings of a process whose names contain this text.
pub(crate) fn uses(process: Pid, name: &str) -> (usize, usize) {
    let directory = format!("/proc/{}", process.as_raw_nonzero());
    let files = fs::read_dir(format!("{directory}/fd")).unwrap();
    let targets = files.filter_map(|file| fs::read_link(file.ok()?.path()).ok());
    let files = targets.filter(|target| target.to_string_lossy().contains(name));
    let maps = fs::read_to_string(format!("{directory}/maps")).unwrap();
    (
        files.count(),
        maps.lines().filter(|line| line.contains(name)).count(),
    )
}

#[test]
#[ignore = "needs a lab host"]
fn a_parent_and_its_children_continue_from_the_same_state() {
    if has_run_alone() {
        return;
    }
    let (mut console, files) = Console::new();
    let mut vm = Vm::new(counting_spec(), Some(files)).unwrap();
    let (end_reader, end_writer) = pipe().unwrap();
    let (mut consoles, files): (Vec<_>, Vec<_>) = (0..3).map(|_| Console::new()).unzip();
    vm.act(Action::Start).unwrap();
    while console.count() < 5 {}

    let (children, vm) = thread::spawn(move || {
        confine(&vm);
        let children = files.into_iter().zip(["one", "two", "three"]);
        let children = children
            .map(|(files, name)| child(name, files, end_reader.try_clone().unwrap().into()));
        let forked = fork(&mut vm, children.collect(), Vec::new()).unwrap();
        assert_eq!(vm.state(), VmState::Running);
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    })
    .join()
    .unwrap();

    let at_fork = console.count();
    for console in &mut consoles {
        console.goes_on_from(at_fork.saturating_sub(5));
    }
    console.goes_on_from(at_fork);
    for child in &children {
        // The children have their own machine, and no resources of the parent's machine.
        assert_eq!(uses(*child, "kvm-vm"), (1, 0));
        assert_eq!(uses(*child, "kvm-vcpu:"), (2, 2));
        assert_eq!(uses(*child, "kvm-vcpu-stats:"), (2, 0));
        // One io_uring instance, which the worker of the disk has open and waits for.
        let (rings, mappings) = uses(*child, "io_uring");
        assert!(rings == 2 && mappings <= 2, "{rings} {mappings}");
    }
    // The children do not depend on their parent.
    drop(vm);
    for console in &mut consoles {
        let count = console.count();
        console.goes_on_from(count);
    }
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn a_child_can_have_children() {
    if has_run_alone() {
        return;
    }
    let (mut console, files) = Console::new();
    let mut vm = Vm::new(counting_spec(), Some(files)).unwrap();
    let (end_reader, end_writer) = pipe().unwrap();
    let (mut of_child, child_files) = Console::new();
    let (mut of_grandchild, grandchild_output) = Console::with_writer();
    vm.act(Action::Start).unwrap();
    while console.count() < 5 {}

    let children = thread::spawn(move || {
        confine(&vm);
        let has_a_child = Child {
            name: "child".to_owned(),
            console: Some(child_files),
            on_stop: None,
            networks: Vec::new(),
            vsock: None,
            overlays: Vec::new(),
            metadata: None,
            files: vec![end_reader.into(), grandchild_output],
            run: Box::new(|vm, mut files| {
                let mut vm = vm.unwrap();
                let console = output_to(files.pop().unwrap());
                let end = files.pop().unwrap();
                assert_eq!(vm.name(), "child");
                let forked = fork(
                    &mut vm,
                    vec![child("grandchild", console, end.try_clone().unwrap())],
                    Vec::new(),
                );
                assert!(forked.unwrap().children.iter().all(Result::is_ok));
                run_until_closed(&mut vm, end)
            }),
        };
        let forked = fork(&mut vm, vec![has_a_child], Vec::new()).unwrap();
        forked.children.into_iter().map(Result::unwrap).collect()
    })
    .join()
    .unwrap();
    of_grandchild.goes_on_from(5);
    of_child.goes_on_from(5);
    end(children, end_writer);
}

/// Restores a VM from a memory server, so that most of its memory is missing.
fn restored_from_server(directory: &Directory, files: ConsoleFiles) -> Vm {
    let memory = File::open(directory.0.join(MEMORY_FILE)).unwrap();
    let socket = directory.0.join("memory-server");
    // The thread remains until the end of the process, because no thread may end during a fork.
    drop(serve::<()>(&socket, move |mut client| {
        let _ = client.serve(&memory);
        loop {
            thread::park();
        }
    }));
    let saved = SavedVm::open(&directory.0).unwrap();
    let source = from_server(&socket, MemoryLoad::Lazy);
    let vm = saved.restore(&source, SavedClock::CatchUp, Some(files));
    let vm = vm.unwrap();
    assert!(is_restoring(&vm));
    vm
}

#[test]
#[ignore = "needs a lab host"]
fn a_fork_loads_the_missing_memory_of_the_parent() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-lazily");
    let (mut console, files) = Console::new();
    let mut vm = Vm::new(counting_spec(), Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    while console.count() < 5 {}
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    drop(vm);

    let (_parent_console, files) = Console::new();
    let mut vm = restored_from_server(&directory, files);
    let (end_reader, end_writer) = pipe().unwrap();
    let (mut console, files) = Console::new();
    let children = thread::spawn(move || {
        confine(&vm);
        let forked = fork(
            &mut vm,
            vec![child("child", files, end_reader.into())],
            Vec::new(),
        )
        .unwrap();
        assert_eq!(vm.state(), VmState::Paused);
        forked.children.into_iter().map(Result::unwrap).collect()
    })
    .join()
    .unwrap();
    console.goes_on_from(5);
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn a_failed_fork_reports_that_it_has_loaded_the_memory() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-in-vain");
    let mut vm = Vm::new(counting_spec(), Some(no_console())).unwrap();
    vm.act(Action::Start).unwrap();
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    drop(vm);

    let mut vm = restored_from_server(&directory, no_console());
    let (end_reader, _end_writer) = pipe().unwrap();
    let children = (0..50).map(|_| {
        let end = end_reader.try_clone().unwrap();
        child("child", no_console(), end.into())
    });
    let children = children.collect();
    // One free descriptor suffices for the memory from the server, but not for the files of all
    // children.
    let next = File::open("/dev/null").unwrap().as_raw_fd();
    let limit = getrlimit(Resource::Nofile);
    let exhausted = Rlimit {
        current: Some(u64::try_from(next).unwrap() + 1),
        ..limit
    };
    setrlimit(Resource::Nofile, exhausted).unwrap();
    let error = fork(&mut vm, children, Vec::new()).map(drop);
    setrlimit(Resource::Nofile, limit).unwrap();
    error.unwrap_err();
    assert!(!is_restoring(&vm));
    assert!(vm.is_memory_restored());
}

#[test]
#[ignore = "needs a lab host"]
fn a_truncated_snapshot_stops_a_fork() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-truncated");
    let mut vm = Vm::new(counting_spec(), Some(no_console())).unwrap();
    vm.act(Action::Start).unwrap();
    vm.save(directory.files()).unwrap();
    outcome(&mut vm).unwrap();
    drop(vm);

    let saved = SavedVm::open(&directory.0).unwrap();
    let vm = saved.restore(
        &MemoryLoad::Lazy.into(),
        SavedClock::CatchUp,
        Some(no_console()),
    );
    let mut vm = vm.unwrap();
    let (end_reader, end_writer) = pipe().unwrap();
    let console = no_console();
    let children = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            run: Box::new(|vm, _| {
                let mut vm = vm.unwrap();
                vm.act(Action::Resume).unwrap();
                wait_until_stopped(&mut vm);
                let error = vm.stop_cause().and_then(|stop| stop.error.as_ref());
                let code = error.map(kiln_vmm::MachineError::code);
                u8::from(code != Some(ErrorCode::SnapshotNotRead))
            }),
            ..child("child", console, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        forked.children.into_iter().map(Result::unwrap).collect()
    })
    .join()
    .unwrap();
    let memory = File::options()
        .write(true)
        .open(directory.0.join(MEMORY_FILE));
    let memory = memory.unwrap();
    // No access needs the last byte, so only the check of the size finds the loss.
    memory
        .set_len(memory.metadata().unwrap().len() - 1)
        .unwrap();
    end(children, end_writer);
}

/// The process of a child cannot open its page table, so it finds the used memory in another way.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_of_a_child_is_complete() {
    if has_run_alone() {
        return;
    }
    let (mut console, files) = Console::new();
    let mut spec = counting_spec();
    spec.memory.size = ByteSize::from_mib(512);
    let mut vm = Vm::new(spec, Some(files)).unwrap();
    vm.act(Action::Start).unwrap();
    while console.count() < 5 {}

    let directory = Directory::new("saved-child");
    let SnapshotFiles { state, memory, .. } = directory.files();
    let (end_reader, end_writer) = pipe().unwrap();
    let (written_reader, written_writer) = pipe().unwrap();
    let (mut console, files) = Console::new();
    let children = thread::spawn(move || {
        confine(&vm);
        let child = Child {
            files: vec![state.into(), memory.into(), written_reader.into()],
            run: Box::new(|vm, files| {
                let mut vm = vm.unwrap();
                vm.act(Action::Resume).unwrap();
                let mut files = files.into_iter().map(File::from);
                let (state, memory) = (files.next().unwrap(), files.next().unwrap());
                // The guest writes to memory that the parent has never used. The pipe is closed
                // after its first lines.
                let mut written = files.next().unwrap();
                assert_eq!(written.read(&mut [0]).unwrap(), 0);
                vm.save(SnapshotFiles {
                    state,
                    memory,
                    incremental: None,
                    disks: BTreeMap::new(),
                })
                .unwrap();
                outcome(&mut vm).unwrap();
                vm.kill();
                0
            }),
            ..child("child", files, end_reader.into())
        };
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        forked.children.into_iter().map(Result::unwrap).collect()
    })
    .join()
    .unwrap();
    console.count();
    let printed = console.count();
    drop(written_writer);
    end(children, end_writer);
    let mut output = String::new();
    console.0.read_to_string(&mut output).unwrap();
    let mut counts = output.lines().rev().filter_map(|line| {
        let count = line.strip_prefix("COUNT ")?;
        count.parse::<u32>().ok()
    });
    // The last line can be incomplete.
    let count = counts.nth(1).unwrap_or(printed);

    let (mut console, files) = Console::new();
    let saved = SavedVm::open(&directory.0).unwrap();
    let vm = saved.restore(&MemoryLoad::Eager.into(), SavedClock::CatchUp, Some(files));
    let mut vm = vm.unwrap();
    vm.act(Action::Resume).unwrap();
    console.goes_on_from(count);
}

#[test]
#[ignore = "needs a lab host"]
fn a_refused_fork_has_an_error_code() {
    if has_run_alone() {
        return;
    }
    let code = |spec: VmSpec| {
        let mut vm = Vm::new(spec, None).unwrap();
        fork(&mut vm, Vec::new(), Vec::new()).unwrap_err().code()
    };
    assert_eq!(code(spec()), ErrorCode::NotForkable);
    let mut forkable = spec();
    forkable.lifecycle.forkable = true;
    // The VM has not run yet.
    assert_eq!(code(forkable.clone()), ErrorCode::StateNotAllowed);
    let mut writable = spec_with_root();
    writable.lifecycle.forkable = true;
    let disk = ScratchFile::new("writable");
    File::create(disk.path()).unwrap().set_len(1 << 20).unwrap();
    writable.disks[0].path = disk.path().to_owned();
    writable.disks[0].read_only = false;
    assert_eq!(code(writable), ErrorCode::DeviceNotForkable);
}

/// Returns a child whose guest is reachable over vsock at this path until its end is closed.
fn child_at(
    (listener, path): (UnixListener, PathBuf),
    guest_cid: Option<GuestCid>,
    end: OwnedFd,
) -> Child<'static> {
    Child {
        name: "child".to_owned(),
        console: None,
        on_stop: None,
        networks: Vec::new(),
        vsock: Some(ChildVsock {
            listener,
            path,
            guest_cid,
        }),
        overlays: Vec::new(),
        metadata: None,
        files: vec![end],
        run: Box::new(|vm, mut files| {
            let mut vm = vm.unwrap();
            let cid = vm.spec().vsock.as_ref().unwrap().cid;
            // The socket of the parent.
            assert_ne!(cid, VsockSpec::default().cid);
            run_until_closed(&mut vm, files.pop().unwrap())
        }),
    }
}

/// Kiln drops packets with a CID other than that of the guest. A response therefore proves that the
/// child knows its new CID.
#[test]
#[ignore = "needs a lab host"]
fn each_child_has_its_own_identity() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-identities");
    let sockets = ["parent", "one", "two"].map(|name| directory.0.join(name));
    let [parent, one, two] = &sockets;
    let mut spec = listening(parent);
    spec.lifecycle.forkable = true;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let before = look(parent);
    let (end_reader, end_writer) = pipe().unwrap();
    // The client creates the sockets, because this process no longer can.
    let [first, second] = [one, two].map(|path| (UnixListener::bind(path).unwrap(), path.clone()));
    let (_, console) = Console::new();
    let unused_end = end_reader.try_clone().unwrap();
    let forking = thread::spawn(move || {
        confine(&vm);
        let children = vec![
            child_at(first, None, end_reader.try_clone().unwrap().into()),
            child_at(second, GuestCid::new(4242).ok(), end_reader.into()),
        ];
        let refused = fork(
            &mut vm,
            vec![child("deaf", console, unused_end.into())],
            Vec::new(),
        )
        .unwrap_err();
        let forked = fork(&mut vm, children, Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (refused.code(), children, vm)
    });
    let (refused, children, vm) = forking.join().unwrap();
    assert_eq!(refused, ErrorCode::InvalidValue);

    for socket in [one, two] {
        wait_for_reseeding(socket);
    }
    let seen = sockets.each_ref().map(|socket| look(socket));
    println!("{seen:#?}");
    // The identity of the parent is unchanged, and its guest has not noticed the fork.
    assert_eq!((&seen[0].numbers, seen[0].reseeded), (&before.numbers, 0));
    assert_eq!((seen[1].reseeded, seen[2].reseeded), (1, 1));
    let random: BTreeSet<_> = seen.iter().map(|seen| &seen.random).collect();
    assert_eq!(random.len(), 3);
    for number in 0..3 {
        let numbers: BTreeSet<_> = seen.iter().map(|seen| &seen.numbers[number]).collect();
        assert_eq!(numbers.len(), 3);
    }
    end(children, end_writer);
    drop(vm);
    // The creator of the sockets must remove them.
    assert!(!parent.exists() && one.exists() && two.exists());
}

/// Linux splits a huge page when the parent writes to it while a child shares it.
#[test]
#[ignore = "needs a lab host"]
fn a_parent_regains_its_huge_pages_after_its_child_has_ended() {
    if has_run_alone() {
        return;
    }
    let directory = Directory::new("forked-huge-pages");
    let [parent, own] = ["parent", "child"].map(|name| directory.0.join(name));
    let size = ByteSize::from_mib(272);
    let mut spec = listening(&parent);
    spec.memory.size = size;
    spec.lifecycle.forkable = true;
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let write = |character: char| {
        let write = format!(
            "busybox head -c 100000000 /dev/zero | busybox tr '\\0' {character} \
             | busybox dd of=/tmp/block bs=1M conv=notrunc 2>/dev/null; \
             busybox md5sum </tmp/block"
        );
        ask(&parent, &write)
    };
    write('a');
    let before = mapping(size, "AnonHugePages");

    let (end_reader, end_writer) = pipe().unwrap();
    let listener = UnixListener::bind(&own).unwrap();
    let socket = (listener, own.clone());
    let forking = thread::spawn(move || {
        confine(&vm);
        let child = child_at(socket, None, end_reader.into());
        let forked = fork(&mut vm, vec![child], Vec::new()).unwrap();
        let children: Vec<_> = forked.children.into_iter().map(Result::unwrap).collect();
        (children, vm)
    });
    let (children, vm) = forking.join().unwrap();
    wait_for_reseeding(&own);
    let written = write('b');
    let shared = mapping(size, "AnonHugePages");
    let lost = before.checked_sub(shared).unwrap();
    assert!(
        lost > ByteSize::from_mib(32),
        "{before} before, {shared} after"
    );
    end(children, end_writer);

    let deadline = Instant::now() + Duration::from_secs(60);
    // The guest may have returned a few pages in the meantime.
    let expected = before.checked_sub(ByteSize::from_mib(8)).unwrap();
    while mapping(size, "AnonHugePages") < expected {
        let now = mapping(size, "AnonHugePages");
        assert!(Instant::now() < deadline, "{before} before, {now} now");
        thread::sleep(Duration::from_millis(20));
    }
    let content = ask(&parent, "busybox md5sum </tmp/block");
    assert_eq!(content, written);
    drop(vm);
}
