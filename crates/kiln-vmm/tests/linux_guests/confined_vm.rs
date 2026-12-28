//! A VM whose control thread has the seccomp filter of a real process.

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kiln_confinement::{Confinement, ThreadKind};
use kiln_vmm::Vm;

use crate::vsock::ask;

/// The time limit for a change in the guest.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);

/// A task for the thread of a VM.
type Task = Box<dyn FnOnce(&mut Vm) + Send>;

/// A VM in a thread of its own, with the seccomp filter of a real process. The thread processes the
/// events of the VM.
pub(crate) struct ConfinedVm {
    /// The tasks for the thread. The thread ends when the sender is dropped.
    tasks: Option<Sender<Task>>,
    /// The thread.
    thread: Option<JoinHandle<()>>,
}

impl ConfinedVm {
    /// Moves the VM to a thread of this kind.
    pub(crate) fn new(vm: Vm, kind: ThreadKind) -> Self {
        let (tasks, receiver) = channel();
        Self {
            tasks: Some(tasks),
            thread: Some(thread::spawn(move || serve(vm, kind, &receiver))),
        }
    }

    /// Runs a function in the thread of the VM.
    #[track_caller]
    pub(crate) fn call<R: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Vm) -> R + Send + 'static,
    ) -> R {
        let (sender, result) = channel();
        let task: Task = Box::new(move |vm| sender.send(call(vm)).unwrap());
        self.tasks.as_ref().unwrap().send(task).unwrap();
        result.recv().unwrap()
    }
}

impl Drop for ConfinedVm {
    fn drop(&mut self) {
        drop(self.tasks.take());
        let result = self.thread.take().map(JoinHandle::join);
        if !thread::panicking() {
            assert!(matches!(result, Some(Ok(()))), "the VM thread has panicked");
        }
    }
}

/// Runs tasks and processes the events of a VM.
fn serve(mut vm: Vm, kind: ThreadKind, tasks: &Receiver<Task>) {
    vm.confine(&Confinement::new(kind).unwrap()).unwrap();
    loop {
        match tasks.recv_timeout(Duration::from_millis(1)) {
            Ok(task) => task(&mut vm),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        vm.take_events();
        vm.serve_debugger();
    }
    vm.kill();
}

/// Waits until the output of a command in the guest starts with this text.
#[track_caller]
pub(crate) fn wait_for(socket: &Path, command: &str, expected: &str) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let output = ask(socket, command);
        if output.starts_with(expected) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "`{command}` returns {output:?} instead of {expected:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}
