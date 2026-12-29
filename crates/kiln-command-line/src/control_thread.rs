//! The event loop of the control thread, shared by all commands with a VM in their process. The
//! thread waits for files and signals, and is confined.

use std::collections::BTreeSet;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use kiln_api::Server;
use kiln_confinement::{Confinement, ConfinementError, Removal, ThreadKind};
use kiln_spec::{VmSpec, descriptor_in};
use kiln_vmm::{Urgency, Vm, forget_children};
use nix::sys::signal::Signal;
use rustix::event::{PollFd, PollFlags};

use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::one_vm::OneVm;
use crate::signals::{EndSignals, wait};
use crate::stop::REPEAT_INTERVAL;

/// The time without a request after which a process without a VM completes its preparations. A
/// client that has started the process sends its request sooner, and a restore needs only a part of
/// the resources.
const IDLE_TIME: Duration = Duration::from_millis(5);

/// The time for the clients to read the last responses after the end of the VM. A client that reads
/// nothing must not keep the process alive.
const LAST_RESPONSES_TIMEOUT: Duration = Duration::from_secs(5);

/// The size of the stack below [`take_turn`] that the creation of a VM uses, with some reserve.
const STACK_OF_REQUEST: usize = 48 << 10;

/// The paths that this process removes at its end, in addition to those in the spec of its VM.
#[derive(Debug, Default)]
pub(crate) struct OwnPaths {
    /// The files and sockets.
    pub(crate) files: Vec<PathBuf>,
    /// The directory of these files, if it was created for them.
    pub(crate) directory: Option<PathBuf>,
}

/// Confines this thread to the operations of a control thread, before the guest runs. All threads
/// share their memory, so a guest that has compromised another thread could also control this one.
///
/// If the VM can be forked, the kernel reaps the processes of its children automatically from now
/// on.
pub(crate) fn confine_control_thread(own_paths: &OwnPaths, vm: &Vm) -> Result<(), Failure> {
    if vm.spec().lifecycle.forkable {
        forget_children()
            .map_err(|error| host_failure("to change the handling of child processes", &error))?;
    }
    confine(own_paths, vm).map_err(|error| host_failure("to confine a thread", &error.into()))
}

/// Installs the rules. A rule applies to a whole directory, so the thread can also remove other
/// files in it.
fn confine(own_paths: &OwnPaths, vm: &Vm) -> Result<(), ConfinementError> {
    let spec = vm.spec();
    let vsock = spec.vsock.iter().flat_map(|vsock| &vsock.socket);
    // The caller removes the path of a socket that it has passed.
    let vsock = vsock.filter(|socket| descriptor_in(socket).is_none());
    let files = own_paths.files.iter().chain(vsock);
    // Most files are in the same directory.
    let directories: BTreeSet<_> = files.map(|file| parent(file)).collect();
    let kind = if spec.lifecycle.forkable {
        ThreadKind::ForkingControl
    } else if spec.lifecycle.hotplug {
        ThreadKind::HotplugControl
    } else {
        ThreadKind::Control
    };
    let mut confinement = if can_children_connect(spec) {
        Confinement::with_host_sockets(kind)?
    } else {
        Confinement::new(kind)?
    };
    for directory in directories {
        confinement = confinement.allow_removal(Removal::Files, directory)?;
    }
    if let Some(directory) = &own_paths.directory {
        confinement = confinement.allow_removal(Removal::Directories, parent(directory))?;
    }
    vm.confine(&confinement)
}

/// Returns whether a child of a forked VM can need connections to Unix sockets of the host. Its
/// threads inherit the filter of this thread. A fork can change the `host_ports` of a vsock device,
/// and a child connects to the disk servers of its parent.
fn can_children_connect(spec: &VmSpec) -> bool {
    let mut disks = spec.disks.iter();
    let has_server = disks.any(|disk| disk.server.is_some() || disk.layer_server.is_some());
    spec.lifecycle.forkable && (spec.vsock.is_some() || has_server)
}

/// Returns the directory that contains a path.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    }
}

/// The outcome of the event loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Turn {
    /// The condition is met.
    Done,
    /// A signal has ended the VM.
    Signalled,
}

/// Serves the VM and the clients of its API until `is_enough` returns true and all responses are
/// sent, or until the clients have not read them in time.
///
/// A signal ends the VM and the loop. The first signal presses the power button of a running guest.
/// The VM is killed at the second signal, or at the time limit in its spec.
pub(crate) fn take_turns_until(
    is_enough: impl Fn(&OneVm) -> bool,
    signals: &EndSignals,
    mut server: Option<&mut Server>,
    vm: &mut OneVm,
) -> Result<Turn, Failure> {
    let has_output = |server: &Option<&mut Server>| {
        let server = server.as_deref();
        server.is_some_and(Server::has_output)
    };
    let mut shutdown: Option<Shutdown> = None;
    let mut enough_since = None;
    loop {
        enough_since = is_enough(vm).then(|| enough_since.unwrap_or_else(Instant::now));
        let time_for_clients =
            enough_since.map(|since| LAST_RESPONSES_TIMEOUT.saturating_sub(since.elapsed()));
        if time_for_clients.is_some_and(|time| time.is_zero() || !has_output(&server)) {
            return Ok(Turn::Done);
        }
        if let Some(shutdown) = &mut shutdown {
            shutdown.repeat_request(vm);
        }
        let time_to_next_step = shutdown.as_ref().map(Shutdown::time_to_next_step);
        let time_left = [time_to_next_step, time_for_clients]
            .into_iter()
            .flatten()
            .min();
        let request = take_turn(signals, server.as_deref_mut(), vm, time_left)?;
        let must_end = match (&shutdown, request) {
            (None, None) => false,
            (None, Some(EndRequest::ShutDown)) => {
                shutdown = Shutdown::begin(vm);
                shutdown.is_none()
            }
            (_, Some(_)) => true,
            (Some(shutdown), None) => vm.is_over() || shutdown.has_timed_out(),
        };
        if must_end {
            vm.kill();
            // Clients that follow the VM also receive its last event.
            if let Some(server) = server {
                server.serve(vm);
            }
            return Ok(Turn::Signalled);
        }
    }
}

/// A graceful shutdown after a signal.
#[derive(Debug)]
struct Shutdown {
    /// The start time.
    started: Instant,
    /// The time of the last request.
    requested: Instant,
    /// The time limit for the guest.
    timeout: Duration,
}

impl Shutdown {
    /// Presses the power button. Returns `None` if no guest is running.
    fn begin(vm: &mut OneVm) -> Option<Self> {
        let timeout = vm.shut_down_guest()?;
        tell(format_args!(
            "shutting down the guest; send the signal again to kill the VM"
        ));
        let now = Instant::now();
        Some(Self {
            started: now,
            requested: now,
            timeout,
        })
    }

    /// Presses the power button again if the guest has not reacted for some time.
    fn repeat_request(&mut self, vm: &mut OneVm) {
        if self.requested.elapsed() >= REPEAT_INTERVAL {
            self.requested = Instant::now();
            // The guest may just have stopped, which the caller finds out.
            let _ = vm.shut_down_guest();
        }
    }

    /// Returns the time until the next request or the time limit.
    fn time_to_next_step(&self) -> Duration {
        let repetition = REPEAT_INTERVAL.saturating_sub(self.requested.elapsed());
        repetition.min(self.time_left())
    }

    /// Returns the remaining time.
    fn time_left(&self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }

    /// Returns whether the time limit has passed, and reports it.
    fn has_timed_out(&self) -> bool {
        let has_timed_out = self.time_left().is_zero();
        if has_timed_out {
            let seconds = self.timeout.as_secs_f64();
            tell(format_args!(
                "the guest did not shut down within {seconds} s, and was killed"
            ));
        }
        has_timed_out
    }
}

/// Lets the host allocate the stack for the first request, which would otherwise wait for a page
/// fault at each page.
#[inline(never)]
fn allocate_stack() {
    #[expect(
        clippy::large_stack_arrays,
        reason = "the function exists to use the stack"
    )]
    let stack = [0_u8; STACK_OF_REQUEST];
    black_box(&stack);
}

/// Waits for an event, at most for `timeout`, and processes the events of the VM and its clients.
/// Returns the request of a signal, if one has arrived.
fn take_turn(
    signals: &EndSignals,
    mut server: Option<&mut Server>,
    vm: &mut OneVm,
    timeout: Option<Duration>,
) -> Result<Option<EndRequest>, Failure> {
    let time_to_repetition = server
        .as_ref()
        .and_then(|server| server.time_to_repetition());
    let clients = server.iter().flat_map(|server| server.files());
    let mut files: Vec<_> = clients.collect();
    files.push(PollFd::new(signals, PollFlags::IN));
    files.extend(
        vm.machine_events()
            .map(|events| PollFd::new(events, PollFlags::IN)),
    );
    files.extend(
        vm.deadline_alarm()
            .map(|alarm| PollFd::from_borrowed_fd(alarm, PollFlags::IN)),
    );
    files.extend(
        vm.debugger_interest()
            .map(|(debugger, events)| PollFd::from_borrowed_fd(debugger, events)),
    );
    let is_prepared = vm.is_prepared();
    let idle_time = (!is_prepared).then_some(IDLE_TIME);
    let time_to_check = vm.time_to_next_check();
    let timeouts = [timeout, time_to_check, time_to_repetition, idle_time];
    let timeout = timeouts.into_iter().flatten().min();
    let is_idle = !wait(&mut files, timeout)?;
    drop(files);
    if is_idle && !is_prepared {
        vm.complete_preparations(Urgency::Idle);
        allocate_stack();
        // The first use of the clock searches the vDSO of the kernel for the function.
        black_box(SystemTime::now());
    }
    vm.take_machine_events();
    if let Some(server) = &mut server {
        server.serve(vm);
    }
    vm.serve_debugger();
    // The failure is reported to the client that starts the guest, which cannot run until then.
    if let Err(error) = vm.prepare_to_run() {
        log::warn!("cannot prepare the start of the guest: {error}");
    }
    vm.prepare_to_resume();
    Ok(signals.next().map(EndRequest::of))
}

/// The request of a signal to the process of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EndRequest {
    /// Shut the guest down, then end.
    ShutDown,
    /// End immediately.
    Kill,
}

impl EndRequest {
    /// Returns the request of a signal.
    fn of(signal: Signal) -> Self {
        match signal {
            Signal::SIGQUIT => Self::Kill,
            _ => Self::ShutDown,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::{env, fs, process, thread};

    use kiln_api::EventLog;

    use super::*;
    use crate::version;

    /// The time after which the client of the test leaves, so that the test ends in any case.
    const CLIENT_TIME: Duration = Duration::from_secs(20);

    #[test]
    fn a_client_that_reads_nothing_does_not_keep_the_process() {
        let path = env::temp_dir().join(format!("kiln-control-{}", process::id()));
        let listener = UnixListener::bind(&path).unwrap();
        let mut server = Server::with_listener(listener, version::of_this_process()).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        fs::remove_file(&path).unwrap();
        client.set_nonblocking(true).unwrap();
        let mut vm = OneVm::Deleted {
            name: "web".to_owned(),
            events: EventLog::new(),
        };
        while !server.has_output() {
            // This fails when the server has not read the previous requests yet.
            let _ = client.write(b"GET /v1/version HTTP/1.1\r\n\r\n");
            server.serve(&mut vm);
        }
        thread::spawn(move || {
            thread::sleep(CLIENT_TIME);
            drop(client);
        });
        let signals = EndSignals::block().unwrap();
        let begin = Instant::now();
        let turn = take_turns_until(OneVm::is_finished, &signals, Some(&mut server), &mut vm);
        assert_eq!(turn.unwrap(), Turn::Done);
        assert!(begin.elapsed() >= LAST_RESPONSES_TIMEOUT);
        assert!(
            begin.elapsed() < CLIENT_TIME,
            "the server waits for the client"
        );
    }
}
