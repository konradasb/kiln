//! Forks in the VM process, and the process of a child.
//!
//! A child has the same seccomp filter or sandbox as this process, so it cannot open files. All its
//! resources come from the client that requested the fork: the API socket, the standard files and
//! the files of its devices. The child serves its VM like any other process. It removes no paths at
//! its end, because the client has created them.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};

use kiln_api::{
    CreateForks, ForkedChild, Forks, HostProcess, NewChild, NewNetwork, NewVsock, Problem, Server,
    Version,
};
use kiln_spec::{NetworkBackend, NetworkSpec, OnStop, SerialOutput, SerialSpec, VmSpec};
use kiln_vmm::{
    Action, Child, ChildNetwork, ChildVsock, ConsoleFiles, ConsoleOutput, ForkError, FrameStream,
    GuestCid, HostNetwork, MachineError, NewOverlay, OverlayLocation, Tap, VhostFile, Vm,
};
use rustix::process::setsid;
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};
use serde::{Deserialize, Serialize};

use super::{OneVm, document};
use crate::control_thread::take_turns_until;
use crate::diagnostics::{forget_vm, limit_waits, name_vm_in_text, report};
use crate::failure::{Failure, host_failure};
use crate::signals::EndSignals;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

pub(crate) use system::prepare_children;

/// The exit code of a failed child. No process waits for it, so the cause is in its log.
const FAILED: u8 = 1;

/// A standard file of a process.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
enum StandardFile {
    /// Standard input.
    Input,
    /// Standard output.
    Output,
    /// Standard error.
    Error,
}

/// The work of a child process.
#[derive(Debug, Deserialize, Serialize)]
struct ChildPlan<'a> {
    /// The standard files that the passed files replace. The listener precedes them.
    standard: Vec<StandardFile>,
    /// Whether the VM runs immediately.
    start: bool,
    /// The version document for the clients of the child.
    version: Cow<'a, Version>,
}

impl OneVm {
    /// Forks the VM, which must exist.
    #[expect(unsafe_code, reason = "a fork is unsafe")]
    pub(super) fn fork_vm(
        &mut self,
        name: &str,
        request: CreateForks<OwnedFd>,
        version: &Version,
    ) -> Result<Forks, Box<Problem>> {
        self.prepare_to_run()?;
        self.take_machine_events();
        let spec = self.named(name)?.spec().clone();
        if !spec.lifecycle.forkable {
            // The filter of this thread forbids even the preparation of a fork.
            return Err(Failure::from(ForkError::NotForkable).into());
        }
        let names: Vec<_> = request
            .children
            .iter()
            .map(|new| new.name.clone())
            .collect();
        if names.is_empty() {
            return Err(Problem::invalid_value(
                "/children",
                "at least one child is required",
            ));
        }
        let start = request.start;
        let children = request.children.into_iter().enumerate();
        let children = children.map(|(index, new)| {
            let place = format!("/children/{index}");
            child(new, &spec, &place, start, version)
        });
        let children = children.collect::<Result<Vec<_>, _>>()?;
        let overlays = overlays(request.disks, &spec, "")?;
        // SAFETY: the program has an allocator that supports forks, as `run` requires. No thread
        // starts or ends during the fork, because the threads of a VM process run as long as the
        // VM. A child uses only its VM and the files that it receives.
        let forked = self.change(|vm| unsafe { vm.fork(children, overlays) });
        let forked = forked.transpose();
        let forked = forked.map_err(Failure::from)?;
        let processes = forked.into_iter().flat_map(|forked| forked.children);
        let children = names.into_iter().zip(processes);
        Ok(Forks {
            vm: self.named(name).map(document)?,
            children: children
                .map(|(name, process)| answer(name, process))
                .collect(),
        })
    }
}

/// Returns the part of the response for a child.
fn answer(name: String, process: io::Result<rustix::process::Pid>) -> ForkedChild {
    match process {
        Ok(process) => ForkedChild {
            name,
            process: Some(HostProcess {
                id: process.as_raw_nonzero().get().unsigned_abs(),
            }),
            problem: None,
        },
        Err(error) => {
            let problem: Box<Problem> = host_failure("to create a process", &error).into();
            ForkedChild {
                name,
                process: None,
                problem: Some(*problem),
            }
        }
    }
}

/// Returns a child of the VM with the spec `parent`. `place` is its position in the request.
fn child<'a>(
    new: NewChild<OwnedFd>,
    parent: &VmSpec,
    place: &str,
    start: bool,
    version: &'a Version,
) -> Result<Child<'a>, Box<Problem>> {
    check(&new, parent, place)?;
    let console = console(&new, parent)?;
    let networks = networks(new.networks, &parent.networks, place)?;
    let vsock = new.vsock.map(|vsock| child_vsock(vsock, place));
    let mut standard = Vec::new();
    let mut files = vec![new.listener];
    for (which, file) in [
        (StandardFile::Input, new.stdin),
        (StandardFile::Output, new.stdout),
        (StandardFile::Error, new.stderr),
    ] {
        if let Some(file) = file {
            standard.push(which);
            files.push(file);
        }
    }
    let plan = ChildPlan {
        standard,
        start,
        version: Cow::Borrowed(version),
    };
    let run = system::main_for(plan);
    Ok(Child {
        name: new.name,
        console,
        // The clients need to learn the reason for a stop.
        on_stop: Some(OnStop::Stay),
        networks,
        vsock: vsock.transpose()?,
        metadata: new.metadata,
        overlays: overlays(new.disks, parent, place)?,
        files,
        run: run.map_err(|error| host_failure("to start a child", &error))?,
    })
}

/// Validates the parts of a child's spec that do not concern its devices.
fn check(new: &NewChild<OwnedFd>, parent: &VmSpec, place: &str) -> Result<(), Box<Problem>> {
    let spec = VmSpec {
        name: Some(new.name.clone()),
        serial: SerialSpec {
            output: SerialOutput::Terminal,
            keep: new.keep,
            path: None,
            rate_limit: parent.serial.rate_limit,
        },
        metadata: new.metadata.clone().or_else(|| parent.metadata.clone()),
        ..parent.clone()
    };
    spec.validate().map_err(|error| {
        let mut problem = Problem::of_spec(&error, place);
        // The output of a child is not configurable, so its only field is `keep`.
        let pointer = problem.pointer.take();
        problem.pointer = pointer.map(|pointer| pointer.replace("/serial/keep", "/keep"));
        Box::new(problem)
    })
}

/// Returns the console files of a child, if its parent has a console.
fn console(new: &NewChild<OwnedFd>, parent: &VmSpec) -> Result<Option<ConsoleFiles>, Box<Problem>> {
    if parent.serial.output == SerialOutput::None {
        return Ok(None);
    }
    let output = match &new.stdout {
        Some(file) => file.try_clone(),
        None => io::stdout().as_fd().try_clone_to_owned(),
    };
    let output = output.and_then(|output| ConsoleOutput::file(File::from(output), new.keep));
    let output = output.map_err(|error| host_failure("to use the output file", &error))?;
    Ok(Some(ConsoleFiles {
        input: None,
        output,
        end_key: None,
        written: None,
    }))
}

/// Returns the vsock endpoint of a child on the host.
fn child_vsock(new: NewVsock<OwnedFd>, place: &str) -> Result<ChildVsock, Box<Problem>> {
    let guest_cid = new.cid.map(GuestCid::new).transpose();
    let pointer = format!("{place}/vsock/cid");
    Ok(ChildVsock {
        listener: UnixListener::from(new.listener),
        path: new.socket,
        guest_cid: guest_cid
            .map_err(|error| Problem::invalid_value(&pointer, error.to_string()))?,
    })
}

/// Returns the networks of a child, in the order of the spec.
fn networks(
    mut new: BTreeMap<String, NewNetwork<OwnedFd>>,
    cards: &[NetworkSpec],
    place: &str,
) -> Result<Vec<ChildNetwork>, Box<Problem>> {
    let place = format!("{place}/networks");
    let cards = cards
        .iter()
        .filter_map(|card| Some((card.id.as_deref()?, card.backend)));
    let networks = cards.map(|(id, backend)| {
        let new = new.remove(id);
        let new = new.ok_or_else(|| {
            Problem::invalid_value(&place, format!("the network card `{id}` is missing"))
        })?;
        network(new, backend)
            .map_err(|detail| Problem::invalid_value(format!("{place}/{id}"), detail))
    });
    let networks = networks.collect::<Result<_, _>>()?;
    refuse_others(&new, &place, "a network card with the ID")?;
    Ok(networks)
}

/// Returns a network that a client has created, or a description of the problem. `backend` is that
/// of the card.
pub(super) fn network(
    new: NewNetwork<OwnedFd>,
    backend: NetworkBackend,
) -> Result<ChildNetwork, String> {
    let is_plain = new.tap.is_none()
        && new.rules.is_none()
        && new.address.is_none()
        && new.other_queues.is_empty()
        && new.vhost.is_empty();
    if backend == NetworkBackend::User && is_plain {
        let stream = FrameStream::new(UnixStream::from(new.device));
        let stream = stream.map_err(|error| format!("cannot use the socket: {error}"))?;
        return Ok(ChildNetwork::User {
            stream,
            ports: new.ports,
        });
    }
    if !new.ports.is_empty() {
        return Err("only a `user` network has `ports`".to_owned());
    }
    let queues = [new.device].into_iter().chain(new.other_queues).collect();
    let tap = Tap::from_files(queues, new.mtu)
        .map_err(|error| format!("cannot use the file as a tap device: {error}"))?;
    let vhost = new.vhost.into_iter().map(VhostFile::from_passed);
    let vhost = vhost.collect::<Result<Vec<_>, _>>();
    let vhost = vhost.map_err(|error| format!("cannot use `vhost`: {error}"))?;
    if new.tap.is_none() && !vhost.is_empty() {
        return Err("`vhost` requires the name of the tap device in `tap`".to_owned());
    }
    match (new.tap, new.rules, new.address) {
        (Some(name), None, None) => Ok(ChildNetwork::Tap { name, tap, vhost }),
        (None, Some(rules), Some(address)) => Ok(ChildNetwork::Automatic(HostNetwork {
            tap,
            rules: rules.into(),
            address,
        })),
        _ => Err("either `tap`, or both `rules` and `address` are required".to_owned()),
    }
}

/// Returns the new overlays of a VM or a child, in the order of the spec.
fn overlays(
    mut new: BTreeMap<String, kiln_api::NewOverlay<OwnedFd>>,
    spec: &VmSpec,
    place: &str,
) -> Result<Vec<NewOverlay>, Box<Problem>> {
    let place = format!("{place}/disks");
    let disks = spec.disks.iter().filter(|disk| disk.has_overlay());
    let overlays = disks.filter_map(|disk| disk.id.as_deref()).map(|id| {
        let new = new.remove(id);
        let new = new.ok_or_else(|| {
            Problem::invalid_value(&place, format!("the overlay of the disk `{id}` is missing"))
        })?;
        let place = format!("{place}/{id}");
        let location = match (new.overlay, new.temporary_overlay) {
            (Some(path), None) => OverlayLocation::File(path),
            (None, Some(directory)) => OverlayLocation::Temporary(directory),
            _ => {
                let detail = "exactly one of `overlay` and `temporary_overlay` is required";
                return Err(Problem::invalid_value(&place, detail));
            }
        };
        NewOverlay::from_files(location, new.writable.into(), new.readable.into())
            .map_err(|error| Problem::invalid_value(&place, error.to_string()))
    });
    let overlays = overlays.collect::<Result<_, _>>()?;
    refuse_others(&new, &place, "a disk with an overlay and the ID")?;
    Ok(overlays)
}

/// Fails if the request contains a resource for a device that the VM does not have.
fn refuse_others<T>(
    others: &BTreeMap<String, T>,
    place: &str,
    device: &str,
) -> Result<(), Box<Problem>> {
    others.keys().next().map_or(Ok(()), |id| {
        Err(Problem::invalid_value(
            place,
            format!("the VM does not have {device} `{id}`"),
        ))
    })
}

impl ChildPlan<'_> {
    /// Carries out the plan, and returns the exit code of the process.
    fn exit_code(self, vm: Result<Vm, MachineError>, files: Vec<OwnedFd>) -> u8 {
        forget_vm();
        let result = self.carry_out(vm, files);
        log::logger().flush();
        match result {
            Ok(()) => 0,
            Err(failure) => {
                report(&failure);
                FAILED
            }
        }
    }

    /// Serves the VM of a child until its deletion or a signal.
    fn carry_out(self, vm: Result<Vm, MachineError>, files: Vec<OwnedFd>) -> Result<(), Failure> {
        let mut files = files.into_iter();
        // The listener is the first file.
        let listener = files.next().ok_or_else(|| {
            host_failure("to use the API socket", &io::ErrorKind::NotFound.into())
        })?;
        for (which, file) in self.standard.into_iter().zip(files) {
            let replaced = match which {
                StandardFile::Input => dup2_stdin(file),
                StandardFile::Output => dup2_stdout(file),
                StandardFile::Error => dup2_stderr(file),
            };
            replaced.map_err(|error| host_failure("to replace a standard file", &error.into()))?;
        }
        limit_waits();
        name_vm_in_text();
        // The child must not receive the signals of its parent's terminal.
        setsid().map_err(|error| host_failure("to create a session", &error.into()))?;
        let signals =
            EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
        let mut vm = OneVm::of(vm?);
        if self.start {
            vm.change(|vm| vm.act(Action::Resume)).transpose()?;
        }
        // Later operations do not belong to the fork.
        let _entered = kiln_trace::enter(None);
        let version = Version {
            // The ID belongs to the process that the caller has started.
            launch_id: None,
            ..self.version.into_owned()
        };
        let server = Server::with_listener(listener.into(), version);
        let mut server = server.map_err(|error| host_failure("to use the API socket", &error))?;
        take_turns_until(OneVm::is_finished, &signals, Some(&mut server), &mut vm)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use kiln_units::ByteSize;
    use serde_json::json;

    use super::*;

    /// Returns a spec with one device of each type.
    fn parent() -> VmSpec {
        let mut spec: VmSpec = serde_json::from_value(json!({
            "name": "web",
            "boot": { "kernel": "/vmlinux" },
            "disks": [{ "path": "/base", "read_only": true }, { "path": "/a", "overlay": "/b" }],
            "networks": [{ "tap": "tap0" }],
        }))
        .unwrap();
        spec.name_devices();
        spec
    }

    /// Returns a child with this name. Its listener is not a socket.
    fn new_child(name: &str) -> NewChild<OwnedFd> {
        NewChild {
            name: name.to_owned(),
            listener: UnixStream::pair().unwrap().0.into(),
            stdin: None,
            stdout: None,
            keep: None,
            stderr: None,
            networks: BTreeMap::new(),
            vsock: None,
            disks: BTreeMap::new(),
            metadata: None,
        }
    }

    /// Returns a file that is neither an overlay nor a tap device.
    fn wrong_file() -> OwnedFd {
        File::open("/dev/null").unwrap().into()
    }

    #[test]
    fn a_problem_contains_the_position_of_the_child() {
        let pointer = |problem: Box<Problem>| {
            assert_eq!(problem.code, "KILN-E0205", "{problem:?}");
            problem.pointer.unwrap_or_default()
        };
        let checked = |child: &NewChild<OwnedFd>| check(child, &parent(), "/children/2");
        checked(&new_child("web-1")).unwrap();
        let problem = checked(&new_child("a/b")).unwrap_err();
        assert_eq!(pointer(problem), "/children/2/name");
        let small = NewChild {
            keep: Some(ByteSize::from_kib(1)),
            ..new_child("a")
        };
        assert_eq!(pointer(checked(&small).unwrap_err()), "/children/2/keep");

        let overlay = |path: Option<&str>| kiln_api::NewOverlay {
            overlay: path.map(Into::into),
            temporary_overlay: None,
            writable: wrong_file(),
            readable: wrong_file(),
        };
        let overlays = |new: BTreeMap<_, _>| {
            let error = overlays(new, &parent(), "").unwrap_err();
            pointer(error)
        };
        assert_eq!(overlays(BTreeMap::new()), "/disks");
        for path in [None, Some("/c")] {
            assert_eq!(
                overlays([("disk1".to_owned(), overlay(path))].into()),
                "/disks/disk1"
            );
        }

        let network = |new| pointer(networks(new, &parent().networks, "/children/0").unwrap_err());
        assert_eq!(network(BTreeMap::new()), "/children/0/networks");
        let new = NewNetwork {
            device: wrong_file(),
            other_queues: Vec::new(),
            mtu: 1500,
            // The entry has neither the name of a tap device nor the rules of an automatic network.
            tap: None,
            rules: None,
            address: None,
            ports: Vec::new(),
            vhost: Vec::new(),
        };
        let new = [("net0".to_owned(), new)].into();
        assert_eq!(network(new), "/children/0/networks/net0");
        let left = [("net7".to_owned(), ())].into();
        refuse_others(&left, "/networks", "a network card").unwrap_err();
    }
}
