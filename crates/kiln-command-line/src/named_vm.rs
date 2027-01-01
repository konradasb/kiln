//! The VM that a command refers to, on this or another host.

use std::io::ErrorKind;
use std::thread;
use std::time::{Duration, Instant};

use kiln_api::{UpdateVm, Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Error as ClientError, GuestAgent};
use kiln_spec::descriptor_in;

use crate::background::BackgroundVm;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::remote_vm;
use crate::removable::Removable;
use crate::vm_at_socket;
use crate::vm_client::{VmClient, is_gone};

/// The time limit for each check whether a remote VM has stopped.
const LOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// The interval between two checks whether a VM has stopped.
const INTERVAL: Duration = Duration::from_millis(1);

/// The VM that a command refers to.
#[derive(Debug)]
pub(crate) enum NamedVm {
    /// A VM in the runtime directory.
    Background(BackgroundVm),
    /// A VM of this host outside the runtime directory.
    AtSocket(VmClient),
    /// A VM on another host.
    Remote(VmClient),
}

impl NamedVm {
    /// Returns the VM for a name, a unique prefix of a name, a URL, or the path of an API socket.
    /// Fails for a process that waits for its VM.
    pub(crate) fn find(vm: &str) -> Result<Self, Failure> {
        let found = Self::find_or_expected(vm)?;
        found.check_that_it_has_arrived()?;
        Ok(found)
    }

    /// Returns the VM like [`Self::find`], or a process that waits for its VM.
    pub(crate) fn find_or_expected(vm: &str) -> Result<Self, Failure> {
        if remote_vm::is_url(vm) {
            remote_vm::connect(vm).map(Self::Remote)
        } else if vm_at_socket::is_path(vm) {
            vm_at_socket::connect(vm).map(Self::AtSocket)
        } else {
            let found = BackgroundVm::named(vm).map(Self::Background);
            found.map_err(|failure| with_url(failure, vm))
        }
    }

    /// Fails if the VM has not arrived yet.
    pub(crate) fn check_that_it_has_arrived(&self) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.check_that_it_has_arrived(),
            Self::AtSocket(_) | Self::Remote(_) => Ok(()),
        }
    }

    /// Returns the client, for requests that are identical in all cases.
    pub(crate) fn client(&self) -> &VmClient {
        match self {
            Self::Background(vm) => vm.client(),
            Self::AtSocket(client) | Self::Remote(client) => client,
        }
    }

    /// Returns the name, the URL or the socket of the VM for messages.
    pub(crate) fn label(&self) -> &str {
        self.client().label()
    }

    /// Returns the current state of the VM.
    pub(crate) fn vm(&self) -> Result<Vm, Failure> {
        match self {
            Self::Background(vm) => vm.vm(),
            Self::AtSocket(client) | Self::Remote(client) => client.describe(),
        }
    }

    /// Changes the settings of the VM.
    pub(crate) fn update(&self, update: &UpdateVm) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.update(update),
            Self::AtSocket(client) | Self::Remote(client) => client.update(update),
        }
    }

    /// Returns the client of the guest agent. `wait` is the time limit of each request.
    pub(crate) fn agent(&self, wait: Duration) -> Result<GuestAgent, Failure> {
        let (label, vm) = (self.label(), self.vm()?);
        let start = match vm.state {
            VmState::Running => None,
            VmState::Paused => Some(("is paused", "resume")),
            VmState::Created => Some(("has not been started", "start")),
            VmState::Stopped => Some(("has stopped", "start")),
        };
        if let Some((state, command)) = start {
            self.check_migration_finished(&vm)?;
            return Err(Failure {
                code: ErrorCode::StateNotAllowed,
                detail: format!("`{label}` {state}, but the command requires a running guest"),
                fix: Some(format!("run `kiln {command} {label}` first")),
            });
        }
        let spec = match self {
            // The process of the VM could name a socket of another program.
            Self::Background(background) => background.directory().read_vm()?.spec,
            Self::AtSocket(_) | Self::Remote(_) => vm.spec,
        };
        let vsock = spec.vsock.ok_or_else(|| Failure {
            code: ErrorCode::AgentNotReached,
            detail: format!("`{label}` has no vsock device, which the guest agent requires"),
            fix: Some("create the VM with `--vsock cid=3`".to_owned()),
        })?;
        let socket = vsock.socket.filter(|path| descriptor_in(path).is_none());
        let agent = match (self, socket) {
            // An older process of a VM can lack vsock connections over the API.
            (Self::Background(_), Some(socket)) => GuestAgent::new(&socket),
            _ => self.client().agent(),
        };
        Ok(agent.with_timeout(wait))
    }

    /// Checks that the guest of a stopped or paused VM does not run at the destination of a
    /// migration, as far as this host knows. Advice to continue the VM would otherwise lead to two
    /// copies.
    pub(crate) fn check_migration_finished(&self, vm: &Vm) -> Result<(), Failure> {
        match self {
            Self::Background(background) => background.directory().check_migration_finished(vm),
            Self::AtSocket(_) | Self::Remote(_) => Ok(()),
        }
    }

    /// Resumes the guest.
    pub(crate) fn resume(&self) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.resume(),
            Self::AtSocket(client) | Self::Remote(client) => client.resume(),
        }
    }

    /// Starts the VM. A stopped background VM starts again in a new process.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.start(),
            Self::AtSocket(client) | Self::Remote(client) => {
                // The caller may already have blocked the signals.
                let signals = DeferredSignals::block()?;
                client.cancelled_by(signals.file()?).start()
            }
        }
    }

    /// Returns whether the VM has stopped or no longer exists. A VM that does not respond may still
    /// be running.
    pub(crate) fn has_stopped(&self) -> bool {
        self.current_state() == Some(VmState::Stopped)
    }

    /// Returns the state, which is that of a stopped VM if the VM no longer exists. Returns `None`
    /// if the VM does not respond.
    pub(crate) fn current_state(&self) -> Option<VmState> {
        let client = match self {
            Self::Background(vm) => return vm.current_state(),
            Self::AtSocket(client) | Self::Remote(client) => client,
        };
        let is_gone = match client.vm(LOOK_TIMEOUT) {
            Ok(vm) => return Some(vm.state),
            Err(error) if is_gone(&error) => true,
            // `kiln expose` ends with the VM process, but a gateway continues to answer. Other
            // errors do not show the state of the VM.
            Err(ClientError::HostNotReached { source, .. }) => {
                source.kind() == ErrorKind::ConnectionRefused
            }
            Err(error) => error.code() == Some(ErrorCode::VmNotFound),
        };
        is_gone.then_some(VmState::Stopped)
    }

    /// Returns whether the VM stops within this time.
    pub(crate) fn has_stopped_within(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        while !self.has_stopped() {
            if started.elapsed() > timeout {
                return false;
            }
            thread::sleep(INTERVAL);
        }
        true
    }

    /// Kills the VM and removes its files on this host, if it is one of these VMs.
    pub(crate) fn remove(&self, removable: Removable) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.remove(removable),
            Self::AtSocket(client) | Self::Remote(client) => {
                if removable != Removable::Any {
                    removable.check(client.label(), client.describe()?.state)?;
                }
                client.delete()
            }
        }
    }
}

/// Replaces the fix for an unknown name that looks like the address of another host.
fn with_url(failure: Failure, vm: &str) -> Failure {
    // No name contains a colon.
    if failure.code != ErrorCode::VmNotFound || !vm.contains(':') {
        return failure;
    }
    Failure {
        fix: Some("specify a VM on another host as `https://ADDRESS:PORT`".to_owned()),
        ..failure
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    use kiln_test_files::TestDirectory;
    use serde_json::json;

    use super::*;
    use crate::background::tests::running_vm;
    use crate::runtime_directory::RuntimeDirectory;

    #[test]
    fn an_address_without_a_scheme_leads_to_the_url() {
        let unknown = Failure {
            code: ErrorCode::VmNotFound,
            detail: "unknown".to_owned(),
            fix: Some("use `kiln ps`".to_owned()),
        };
        let fix = |vm| with_url(unknown.clone(), vm).fix.unwrap();
        for address in ["10.0.0.2:7443", "http://10.0.0.2:7443"] {
            assert!(fix(address).contains("https://ADDRESS:PORT"));
        }
        assert_eq!(fix("web"), "use `kiln ps`");
    }

    #[test]
    fn the_agent_is_at_the_recorded_socket() {
        let files = TestDirectory::new("agent-socket");
        let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
        let claim = directory.clone().claim().unwrap();
        let vm_with = |socket| {
            let vsock = json!({ "cid": 3, "socket": files.join(socket) });
            running_vm(serde_json::from_value(json!({ "vsock": vsock })).unwrap())
        };
        directory.write_vm(&vm_with("recorded")).unwrap();
        let recorded = UnixListener::bind(files.join("recorded")).unwrap();
        let other = UnixListener::bind(files.join("other")).unwrap();
        for listener in [&recorded, &other] {
            listener.set_nonblocking(true).unwrap();
        }

        let listener = UnixListener::bind(directory.api_socket()).unwrap();
        let body = serde_json::to_string(&vm_with("other")).unwrap();
        let process = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection.read_exact(&mut [0]).unwrap();
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            connection.write_all((head + &body).as_bytes()).unwrap();
            let _ = connection.read_to_end(&mut Vec::new());
        });
        let vm = NamedVm::Background(BackgroundVm::new(directory));
        let agent = vm.agent(Duration::from_millis(50)).unwrap();
        // Neither socket has a guest agent.
        agent.wait_until_ready().unwrap_err();
        assert!(recorded.accept().is_ok());
        assert_eq!(other.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        drop(vm);
        process.join().unwrap();
        drop(claim);
    }
}
