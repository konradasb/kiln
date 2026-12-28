//! A host, and the operations on it.

use std::ffi::OsStr;
use std::process::Command;
use std::time::{Duration, Instant};

use kiln_api::{Vm, VmList};
use kiln_sdk::Client;
use kiln_spec::check_name;
use serde::de::DeserializeOwned;

use crate::connection::RelayConnector;
use crate::host_output::{HostOutput, run};
use crate::{Destination, HostError, HostStatus, SshProgram, StandardFiles};

/// The time limit for an answer without a user. It includes the 10 s of `ssh` for a connection.
const UNATTENDED_LIMIT: Duration = Duration::from_secs(20);

/// The time limit for an answer if the user may have to type a password.
const ATTENDED_LIMIT: Duration = Duration::from_secs(120);

/// The options of every command whose messages this crate reads.
const LOG_OPTIONS: [&str; 4] = ["--log", "warn", "--log-format", "json"];

/// Whether `ssh` can ask the user a question, such as for a password or an unknown host key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Attendance {
    /// `ssh` asks its questions on the terminal of this process.
    Attended,
    /// Every question makes the connection fail.
    Unattended,
}

/// A host in the list of the user.
#[derive(Clone, Debug)]
pub struct Host {
    /// The name.
    name: String,
    /// The address for `ssh`.
    destination: Destination,
    /// The program for connections.
    ssh: SshProgram,
    /// Whether a user can answer questions.
    attendance: Attendance,
}

/// The VMs of a host.
#[derive(Clone, Debug, PartialEq)]
pub struct VmsOfHost {
    /// The VMs, sorted by name.
    pub vms: Vec<Vm>,
    /// Warnings of the host, for example about a VM that does not respond.
    pub warnings: Vec<String>,
}

impl Host {
    /// Returns the host with this name, which is [unattended](Attendance::Unattended).
    pub(crate) fn new(name: &str, destination: Destination, ssh: SshProgram) -> Self {
        Self {
            name: name.to_owned(),
            destination,
            ssh,
            attendance: Attendance::Unattended,
        }
    }

    /// Returns the same host, on which `ssh` can or cannot ask the user questions.
    #[must_use]
    pub fn with_attendance(self, attendance: Attendance) -> Self {
        Self { attendance, ..self }
    }

    /// Returns the name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the address for `ssh`.
    #[must_use]
    pub fn destination(&self) -> &Destination {
        &self.destination
    }

    /// Returns the VMs of the user on the host.
    ///
    /// # Errors
    ///
    /// Fails if the host does not answer in time, or if Kiln fails there.
    pub fn vms(&self) -> Result<VmsOfHost, HostError> {
        let answer = self.ask(&["ps", "--output", "json"])?;
        let VmList { vms } = self.parse(&answer)?;
        vms.iter().try_for_each(|vm| self.check_vm(vm))?;
        Ok(VmsOfHost {
            vms,
            warnings: answer.messages,
        })
    }

    /// Returns the version of Kiln and the resources of the host.
    ///
    /// # Errors
    ///
    /// Fails if the host does not answer in time, or if Kiln fails there.
    pub fn status(&self) -> Result<HostStatus, HostError> {
        self.parse(&self.ask(&["host", "status"])?)
    }

    /// Returns the state of the VM with this name, or with this unique prefix of its name. The VM
    /// can be stopped, and need not have a process.
    ///
    /// # Errors
    ///
    /// Fails if there is no such VM, or if the host does not answer in time.
    pub fn vm(&self, name: &str) -> Result<Vm, HostError> {
        let vm = self.parse(&self.ask(&["inspect", "--", name])?)?;
        self.check_vm(&vm)?;
        Ok(vm)
    }

    /// Returns a client of the API of the VM with this name.
    ///
    /// Each request has a connection of its own, which `kiln relay` on the host forwards to the API
    /// socket. The first request reports a wrong name. Requests that send open files are not
    /// possible, such as forks.
    #[must_use]
    pub fn client(&self, vm: &str) -> Client {
        Client::with_connector(RelayConnector::new(self.clone(), vm.to_owned()))
    }

    /// Runs `kiln` with these arguments on the host, and returns its output. Without a `limit`, the
    /// command can take any time.
    ///
    /// # Errors
    ///
    /// Fails if the host is not reachable, if the command fails or if it exceeds the time limit.
    pub fn run(
        &self,
        arguments: &[&str],
        limit: Option<Duration>,
    ) -> Result<HostOutput, HostError> {
        let deadline = limit.and_then(|limit| Instant::now().checked_add(limit));
        run(&self.name, &mut self.logged_command(arguments), deadline)
    }

    /// Returns the `ssh` command that runs `kiln` with these arguments on the host. The caller
    /// starts it with standard files of its choice.
    pub fn command(
        &self,
        files: StandardFiles,
        arguments: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> Command {
        let destination = &self.destination;
        self.ssh
            .command(destination, self.attendance, files, arguments)
    }

    /// Returns the command for arguments, whose messages are JSON.
    pub(crate) fn logged_command(&self, arguments: &[&str]) -> Command {
        let arguments = LOG_OPTIONS.iter().chain(arguments);
        self.command(StandardFiles::Separate, arguments)
    }

    /// Returns the time limit for an answer.
    pub(crate) fn answer_limit(&self) -> Duration {
        match self.attendance {
            Attendance::Attended => ATTENDED_LIMIT,
            Attendance::Unattended => UNATTENDED_LIMIT,
        }
    }

    /// Runs a command that only prints a document.
    fn ask(&self, arguments: &[&str]) -> Result<HostOutput, HostError> {
        self.run(arguments, Some(self.answer_limit()))
    }

    /// Parses the document in an output.
    fn parse<T: DeserializeOwned>(&self, output: &HostOutput) -> Result<T, HostError> {
        serde_json::from_slice(&output.output)
            .map_err(|error| HostError::invalid_answer(&self.name, error))
    }

    /// Checks the name of a VM, which later becomes a part of commands and paths.
    fn check_vm(&self, vm: &Vm) -> Result<(), HostError> {
        check_name(&vm.name).map_err(|error| HostError::invalid_answer(&self.name, error))
    }
}
