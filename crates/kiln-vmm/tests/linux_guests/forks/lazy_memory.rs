//! Forks of VMs whose memory is not loaded completely, after a restore from files or from a memory
//! server.

use std::fs::File;
use std::os::fd::AsRawFd;

use super::*;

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
