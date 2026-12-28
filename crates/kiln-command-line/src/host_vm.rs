//! VMs on hosts that this host reaches over SSH.
//!
//! A command refers to such a VM as `HOST/VM`. Both parts have the form of a name, so that this is
//! neither the name of a VM on this host nor a URL. A path such as `./web.sock` is different as
//! well, because no name begins with `.`.
//!
//! Commands of the API use `kiln relay` on the host. Everything else, such as the start of a
//! stopped VM, needs a process there, and runs as a command of `kiln` on the host.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use kiln_api::{Vm, VmState};
use kiln_error_codes::ErrorCode;
use kiln_spec::check_name;
use kiln_ssh_hosts::{Attendance, Host, HostError, HostList, HostListError};

use crate::command_trace;
use crate::failure::Failure;
use crate::terminal_text::escape;
use crate::vm_client::VmClient;

/// The time limit for a command that prints the metrics of a VM.
const METRICS_TIMEOUT: Duration = Duration::from_secs(120);

/// A VM on a host.
#[derive(Debug)]
pub(crate) struct HostVm {
    /// The host.
    host: Host,
    /// The complete name of the VM on the host.
    name: String,
    /// The client of the VM's process, whether or not the process exists.
    client: VmClient,
    /// The state that the search for the name has returned, until its first use.
    first_state: Mutex<Option<Box<Vm>>>,
}

/// Splits `HOST/VM` into the two names. Returns nothing for any other text.
pub(crate) fn split(vm: &str) -> Option<(&str, &str)> {
    let is_name = |name| check_name(name).is_ok();
    vm.split_once('/')
        .filter(|(host, name)| is_name(host) && is_name(name))
}

/// Returns the host with this name. `ssh` can ask the user questions about it.
pub(crate) fn host(name: &str) -> Result<Host, Failure> {
    let host = HostList::of_user()?.host(name)?;
    Ok(host.with_attendance(Attendance::Attended))
}

/// Splits `HOST/VM` like [`split`], if the user has added the host. Otherwise, the text can be a
/// path.
pub(crate) fn split_known(text: &str) -> Result<Option<(&str, &str)>, Failure> {
    let Some((host, name)) = split(text) else {
        return Ok(None);
    };
    let is_known = HostList::of_user()?.contains(host);
    Ok(is_known.then_some((host, name)))
}

/// Returns the failure of a command that does not work with `HOST/VM`, or nothing for the name of a
/// VM on this host.
#[cfg(target_os = "linux")]
pub(crate) fn not_possible(vm: &str) -> Option<Failure> {
    let (host_name, name) = split(vm)?;
    if let Err(failure) = host(host_name) {
        return Some(failure);
    }
    Some(Failure {
        code: ErrorCode::NotPossibleRemotely,
        detail: format!("this command works only on the host of `{vm}`"),
        fix: Some(format!(
            "run it there with `kiln --host {host_name}` and the VM name `{name}`. All paths are \
             then those of the host"
        )),
    })
}

impl HostVm {
    /// Returns the VM with this name on a host, or with this unique prefix of its name.
    pub(crate) fn find(host_name: &str, name: &str) -> Result<Self, Failure> {
        let host = host(host_name)?;
        let vm = host.vm(name)?;
        let client = command_trace::continued_by(host.client(&vm.name));
        let label = format!("{host_name}/{}", vm.name);
        Ok(Self {
            client: VmClient::new(client, vm.name.clone(), label),
            name: vm.name.clone(),
            host,
            first_state: Mutex::new(Some(Box::new(vm))),
        })
    }

    /// Returns the client of the VM's process.
    pub(crate) fn client(&self) -> &VmClient {
        &self.client
    }

    /// Returns the current state of the VM.
    pub(crate) fn vm(&self) -> Result<Vm, Failure> {
        let first = self.first_state.lock();
        let first = first.unwrap_or_else(PoisonError::into_inner).take();
        match first {
            Some(vm) => Ok(*vm),
            None => Ok(self.host.vm(&self.name)?),
        }
    }

    /// Returns the metrics of the VM in the Prometheus text format, also of a stopped one.
    pub(crate) fn metrics(&self) -> Result<String, Failure> {
        let arguments = ["metrics", "--", &self.name];
        let printed = self.host.run(&arguments, Some(METRICS_TIMEOUT))?;
        Ok(String::from_utf8_lossy(&printed.output).into_owned())
    }

    /// Returns whether the VM has stopped or no longer exists. A failed request does not show the
    /// state of the VM, which may still be running.
    pub(crate) fn has_stopped(&self) -> bool {
        match self.host.vm(&self.name) {
            Ok(vm) => vm.state == VmState::Stopped,
            Err(error) => error.code() == Some(ErrorCode::VmNotFound),
        }
    }

    /// Runs a command of `kiln` on the host that changes the VM.
    pub(crate) fn change(&self, command: &[&str]) -> Result<(), Failure> {
        let arguments = [command, &["--", &self.name]].concat();
        Ok(self.host.run(&arguments, None).map(drop)?)
    }
}

/// Returns a failure for each problem on a host. The texts can be from a compromised host.
pub(crate) fn failures_of(error: HostError) -> Vec<Failure> {
    let code = error.code().unwrap_or(ErrorCode::Internal);
    match error {
        HostError::Failed { host, problems } if !problems.is_empty() => problems
            .into_iter()
            .map(|problem| Failure {
                code: problem.code.parse().unwrap_or(ErrorCode::Internal),
                detail: escape(&format!("on the host `{host}`: {}", problem.detail)),
                fix: problem.fix.as_deref().map(escape),
            })
            .collect(),
        error => vec![Failure {
            code,
            detail: escape(&error.to_string()),
            fix: error.fix(),
        }],
    }
}

impl From<HostError> for Failure {
    fn from(error: HostError) -> Self {
        let code = error.code().unwrap_or(ErrorCode::Internal);
        Self {
            code,
            detail: escape(&error.to_string()),
            fix: error.fix().as_deref().map(escape),
        }
    }
}

impl From<HostListError> for Failure {
    fn from(error: HostListError) -> Self {
        Self {
            code: error.code(),
            detail: escape(&error.to_string()),
            fix: error.fix().as_deref().map(escape),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_and_a_vm_have_one_slash_between_two_names() {
        assert_eq!(split("fra1/web"), Some(("fra1", "web")));
        assert_eq!(
            split("fra-1.example/web.2"),
            Some(("fra-1.example", "web.2"))
        );
        for other in [
            "web",
            "./web.sock",
            "../web",
            "/run/web",
            "run/kiln/web",
            "fra1/",
            "/web",
            "fra1/-v",
            "-v/web",
            "fra1/we b",
            "https://10.0.0.2:7443",
            "fra1//web",
        ] {
            assert_eq!(split(other), None, "{other}");
        }
    }
}
