//! The background VMs of a host without KVM, which has none.
//!
//! On such a host, the commands work with VMs on other hosts. The type has no values, so the
//! compiler proves that no operation on a local VM is reachable.

use std::convert::Infallible;

use kiln_api::Vm;
use kiln_error_codes::ErrorCode;

use crate::failure::Failure;
use crate::vm_client::VmClient;

/// A VM on this host. No value of this type exists.
#[derive(Debug)]
pub(crate) struct BackgroundVm(Infallible);

/// A process that waits for its VM.
#[derive(Debug)]
pub(crate) struct WaitingProcess {
    /// The name of the future VM.
    pub(crate) name: String,
    /// The process ID.
    pub(crate) id: u32,
}

impl BackgroundVm {
    /// Fails, because this host has no VMs.
    pub(crate) fn named(name: &str) -> Result<Self, Failure> {
        Err(Failure {
            detail: format!("there is no VM `{name}`, because VMs run only on Linux"),
            ..no_vms()
        })
    }

    /// Fails, because this host has no VMs.
    pub(crate) fn all() -> Result<Vec<Self>, Failure> {
        Err(no_vms())
    }

    /// Fails, because this host has no VMs.
    pub(crate) fn all_with_states() -> Result<Vec<(Self, Vm)>, Failure> {
        Err(no_vms())
    }

    /// Fails, because this host has no VMs.
    pub(crate) fn all_waiting() -> Result<Vec<WaitingProcess>, Failure> {
        Err(no_vms())
    }

    /// Fails, because this host has no VMs.
    pub(crate) fn remove_abandoned() -> Result<(), Failure> {
        Err(no_vms())
    }

    /// Returns false, because this host has no VMs.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the signature is that of a host with KVM"
    )]
    pub(crate) fn remove_data_left_behind(_: &str) -> Result<bool, Failure> {
        Ok(false)
    }

    /// Proves that the caller cannot be reached.
    pub(crate) fn into_never(self) -> ! {
        match self.0 {}
    }

    /// Returns whether no process has removed the VM.
    pub(crate) fn exists(&self) -> bool {
        match self.0 {}
    }

    /// Returns the client of the VM's process.
    pub(crate) fn client(&self) -> &VmClient {
        match self.0 {}
    }

    /// Returns the current state of the VM.
    pub(crate) fn vm(&self) -> Result<Vm, Failure> {
        match self.0 {}
    }

    /// Returns the metrics of the VM.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        match self.0 {}
    }

    /// Starts the VM.
    pub(crate) fn start(&self) -> Result<(), Failure> {
        match self.0 {}
    }

    /// Returns whether the VM has stopped or no longer exists.
    pub(crate) fn has_stopped(&self) -> bool {
        match self.0 {}
    }

    /// Returns whether the VM has not arrived yet.
    pub(crate) fn is_waiting(&self) -> bool {
        match self.0 {}
    }

    /// Kills the VM and removes its files.
    pub(crate) fn remove(&self) -> Result<(), Failure> {
        match self.0 {}
    }

    /// Records the current devices of the VM.
    pub(crate) fn record_devices(&self) -> Result<(), Failure> {
        match self.0 {}
    }
}

/// Returns the failure of a command that requires a VM on this host.
fn no_vms() -> Failure {
    Failure {
        code: ErrorCode::VmNotFound,
        detail: "this host has no VMs, because VMs run only on Linux".to_owned(),
        fix: Some(
            "specify a VM on another host: `HOST/VM` for a host of `kiln host ls`, or a URL such \
             as `https://10.0.0.2:7443`"
                .to_owned(),
        ),
    }
}
