//! The VM that a command refers to, on this or another host.

use std::io::ErrorKind;
use std::thread;
use std::time::{Duration, Instant};

use kiln_api::{Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_sdk::{Error as ClientError, GuestAgent};
use kiln_spec::descriptor_in;

use crate::background::BackgroundVm;
use crate::failure::Failure;
use crate::host_vm::{self, HostVm};
use crate::remote_vm;
use crate::vm_client::VmClient;

/// The time limit for each check whether a remote VM has stopped.
const LOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// The interval between two checks whether a VM has stopped.
const INTERVAL: Duration = Duration::from_millis(1);

/// The interval at which a long command checks whether a VM on this host has stopped.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

/// The same interval for a VM on a host, where each check starts a process over SSH.
const HOST_CHECK_INTERVAL: Duration = Duration::from_secs(10);

/// The VM that a command refers to.
#[derive(Debug)]
pub(crate) enum NamedVm {
    /// A VM in the runtime directory.
    Background(BackgroundVm),
    /// A VM at a URL.
    Remote(VmClient),
    /// A VM on a host that is reached over SSH.
    OnHost(HostVm),
}

impl NamedVm {
    /// Returns the VM for a name, a unique prefix of a name, `HOST/VM` or a URL.
    pub(crate) fn find(vm: &str) -> Result<Self, Failure> {
        if remote_vm::is_url(vm) {
            remote_vm::connect(vm).map(Self::Remote)
        } else if let Some((host, name)) = host_vm::split(vm) {
            HostVm::find(host, name).map(Self::OnHost)
        } else {
            BackgroundVm::named(vm).map(Self::Background)
        }
    }

    /// Returns the client, for requests that are identical in both cases.
    pub(crate) fn client(&self) -> &VmClient {
        match self {
            Self::Background(vm) => vm.client(),
            Self::Remote(client) => client,
            Self::OnHost(vm) => vm.client(),
        }
    }

    /// Returns the name or URL of the VM for messages and other commands.
    pub(crate) fn label(&self) -> &str {
        self.client().label()
    }

    /// Returns the current state of the VM.
    pub(crate) fn vm(&self) -> Result<Vm, Failure> {
        match self {
            Self::Background(vm) => vm.vm(),
            Self::Remote(client) => client.describe(),
            Self::OnHost(vm) => vm.vm(),
        }
    }

    /// Returns the metrics of the VM in the Prometheus text format.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        match self {
            Self::Background(vm) => vm.metrics(),
            Self::Remote(client) => client.metrics(),
            Self::OnHost(vm) => vm.metrics(),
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
            return Err(Failure {
                code: ErrorCode::StateNotAllowed,
                detail: format!("`{label}` {state}, but the command requires a running guest"),
                fix: Some(format!("run `kiln {command} {label}` first")),
            });
        }
        let vsock = vm.spec.vsock.ok_or_else(|| Failure {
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

    /// Returns whether the process of the VM is still waiting for it.
    pub(crate) fn is_waiting(&self) -> bool {
        match self {
            Self::Background(vm) => vm.is_waiting(),
            Self::Remote(_) | Self::OnHost(_) => false,
        }
    }

    /// Starts the VM. A stopped background VM starts again in a new process.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.start(),
            Self::Remote(client) => client.start(),
            Self::OnHost(vm) => vm.change(&["start"]),
        }
    }

    /// Returns whether the VM has stopped or no longer exists.
    pub(crate) fn has_stopped(&self) -> bool {
        match self {
            Self::Background(vm) => vm.has_stopped(),
            Self::Remote(client) => match client.vm(LOOK_TIMEOUT) {
                Ok(vm) => vm.state == VmState::Stopped,
                // `kiln expose` ends with the VM process, but a gateway continues to answer. Other
                // errors do not show the state of the VM, which may still be running.
                Err(ClientError::HostNotReached { source, .. }) => {
                    source.kind() == ErrorKind::ConnectionRefused
                }
                Err(error) => error.code() == Some(ErrorCode::VmNotFound),
            },
            Self::OnHost(vm) => vm.has_stopped(),
        }
    }

    /// Returns the interval at which a long command checks whether the VM has stopped.
    pub(crate) fn check_interval(&self) -> Duration {
        match self {
            Self::Background(_) | Self::Remote(_) => CHECK_INTERVAL,
            Self::OnHost(_) => HOST_CHECK_INTERVAL,
        }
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

    /// Kills the VM and removes its files, except those on the host of a VM with a URL.
    pub(crate) fn remove(&self) -> Result<(), Failure> {
        match self {
            Self::Background(vm) => vm.remove(),
            Self::Remote(client) => client.delete(),
            Self::OnHost(vm) => vm.change(&["rm", "--force"]),
        }
    }
}
