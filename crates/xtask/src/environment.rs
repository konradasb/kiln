//! The machines on which tasks run: a lab host, a Linux VM on this Mac, or this machine.
//!
//! A task describes its files, its program and its results in a [`Job`]. An [`Environment`] runs
//! the job by its own rules, for example with limits for a host that also has other purposes. A new
//! environment therefore changes no task. See decision 0159.

mod aws;
mod guard;
mod host;
mod job;
mod job_share;
mod lab_host;
mod local;
mod lock;
mod mac;
mod nested_vm;
mod vm_image;

use std::error::Error;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};

use crate::architecture::Architecture;
use crate::process;
use lab_host::LabHost;

pub(crate) use aws::{guard, list, stop_all};
pub(crate) use host::Host;
pub(crate) use job::{Files, Job, JobOutcome, Program, remove_directory};
pub(crate) use vm_image::VmImage;

/// The directory for the results of all environments, relative to the workspace root.
const RESULTS_DIRECTORY: &str = ".lab/results";

/// The selection of an environment on the command line.
#[derive(Args, Debug)]
pub(crate) struct Selection {
    /// The machine on which the task runs. The default is `lab` if it is configured, otherwise
    /// `local` on Linux and `mac` on a Mac.
    #[arg(long = "on", value_name = "ENVIRONMENT", value_enum)]
    environment: Option<Environment>,
}

impl Selection {
    /// Returns the selected environment, or the default for this machine.
    pub(crate) fn environment(&self) -> Environment {
        self.environment
            .unwrap_or_else(|| Environment::default_with(LabHost::is_configured()))
    }
}

/// A machine for tests or benchmarks.
#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Environment {
    /// The permanent lab host in `lab/host.json`. `lab/host.example.json` is an example.
    Lab,
    /// An aarch64 Linux VM with KVM on this Mac, which requires an M3 or later.
    Mac,
    /// A bare-metal AWS host with an Intel Sapphire Rapids processor, only for the task.
    AwsIntel,
    /// A bare-metal AWS host with an AMD Zen 5 processor, only for the task.
    AwsAmd,
    /// A bare-metal AWS host with a Graviton3 processor, only for the task.
    AwsArm,
    /// This Linux machine. The tests require KVM and root.
    Local,
}

impl Environment {
    /// Returns the default for this machine, which never is a host that costs money.
    fn default_with(has_lab_host: bool) -> Self {
        if has_lab_host {
            Self::Lab
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Local
        }
    }

    /// Returns the name on the command line.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lab => "lab",
            Self::Mac => "mac",
            Self::AwsIntel => "aws-intel",
            Self::AwsAmd => "aws-amd",
            Self::AwsArm => "aws-arm",
            Self::Local => "local",
        }
    }

    /// Returns the architecture of the machine.
    pub(crate) fn architecture(self) -> Result<Architecture, Box<dyn Error>> {
        Ok(match self {
            Self::Lab => LabHost::load()?.architecture,
            Self::AwsIntel | Self::AwsAmd => Architecture::X86_64,
            Self::Mac | Self::AwsArm => Architecture::Aarch64,
            Self::Local => Architecture::of_this_machine(),
        })
    }

    /// Returns whether the machine exists only for one task, which can then change any setting.
    pub(crate) fn is_rented(self) -> bool {
        matches!(self, Self::AwsIntel | Self::AwsAmd | Self::AwsArm)
    }

    /// Returns the host, which must be permanent.
    pub(crate) fn host(self) -> Result<Host, Box<dyn Error>> {
        match self {
            Self::Lab => Ok(Host::permanent(LabHost::load()?)),
            _ => Err(format!("`{}` is not a permanent host", self.name()).into()),
        }
    }

    /// Fails if this machine cannot use the environment.
    pub(crate) fn check_available(self) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Mac if !cfg!(all(target_os = "macos", target_arch = "aarch64")) => {
                Err("`mac` requires a Mac with an M3 or later".into())
            }
            Self::Local if !cfg!(target_os = "linux") => {
                Err("`local` requires Linux: use `--on mac` or `--on lab`".into())
            }
            _ => Ok(()),
        }
    }

    /// Fails if benchmarks in this environment are not possible, or say nothing about Kiln.
    pub(crate) fn check_benchmarks(self) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Mac => Err(
                "`mac` is not suitable for benchmarks: an exit to KVM takes about \
                              33 µs in its VM"
                    .into(),
            ),
            Self::Local => Err("benchmarks require a lab host: use `--on lab`".into()),
            _ => self.check_available(),
        }
    }

    /// Fails if tests with KVM are not possible in this environment.
    pub(crate) fn check_tests(self) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Local if cfg!(target_os = "linux") && !Path::new("/dev/kvm").exists() => {
                Err("the tests require KVM, but /dev/kvm does not exist".into())
            }
            _ => self.check_available(),
        }
    }

    /// Fails if this environment cannot run a job in a VM with another host kernel.
    pub(crate) fn check_nested_vm(self) -> Result<(), Box<dyn Error>> {
        if !matches!(self, Self::Lab) {
            return Err("other host kernels require a lab host: use `--on lab`".into());
        }
        match self.architecture()? {
            Architecture::X86_64 => Ok(()),
            Architecture::Aarch64 => {
                Err("other host kernels require a lab host with an x86-64 processor".into())
            }
        }
    }

    /// Runs a job on the permanent lab host, in a VM with the image in this directory. Copies its
    /// results to the directory `results`, also after a failure of the script.
    pub(crate) fn run_in_nested_vm(
        self,
        job: &Job,
        image: &Path,
        results: &Path,
    ) -> Result<JobOutcome, Box<dyn Error>> {
        nested_vm::run(&self.host()?, job, image, results)
    }

    /// Runs jobs until one fails, and copies their results to the directory of this environment,
    /// also after a failure. A rented host exists only for these jobs.
    pub(crate) fn run(self, jobs: &[Job]) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Lab => {
                let host = self.host()?;
                let _lock = lock::wait(lock::LAB_HOST)?;
                self.run_each(jobs, |job, to| host.run(job, to))
            }
            Self::Mac => self.run_each(jobs, mac::run),
            Self::AwsIntel => self.run_on_rental(jobs, &aws::INTEL),
            Self::AwsAmd => self.run_on_rental(jobs, &aws::AMD),
            Self::AwsArm => self.run_on_rental(jobs, &aws::ARM),
            Self::Local => self.run_each(jobs, local::run),
        }
    }

    /// Starts a host in AWS, runs jobs on it, and terminates it.
    fn run_on_rental(self, jobs: &[Job], model: &aws::Model) -> Result<(), Box<dyn Error>> {
        let rental = aws::Rental::start(model)?;
        let finished = self.run_each(jobs, |job, to| rental.host.run(job, to));
        // An interruption by AWS explains a failed job.
        rental.end()?;
        finished
    }

    /// Runs jobs until one fails. `run` runs a job, and copies its results to a directory.
    fn run_each(
        self,
        jobs: &[Job],
        run: impl Fn(&Job, &Path) -> Result<(), Box<dyn Error>>,
    ) -> Result<(), Box<dyn Error>> {
        let results = self.results();
        for job in jobs {
            let finished = run(job, &results);
            for name in job.results {
                println!("results: {}", results.join(name).display());
            }
            finished?;
        }
        Ok(())
    }

    /// Returns the directory for the results of this environment.
    pub(crate) fn results(self) -> PathBuf {
        process::workspace_root()
            .join(RESULTS_DIRECTORY)
            .join(self.name())
    }
}

/// Runs the guard of a VM on the permanent lab host: removes the VM when the task has ended.
pub(crate) fn remove_nested_vm() -> Result<(), Box<dyn Error>> {
    nested_vm::guard(&Environment::Lab.host()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_configured_lab_host_is_a_default() {
        assert_eq!(Environment::default_with(true).name(), "lab");
        let own = if cfg!(target_os = "macos") {
            "mac"
        } else {
            "local"
        };
        assert_eq!(Environment::default_with(false).name(), own);
    }

    #[test]
    fn only_a_lab_host_runs_other_host_kernels() {
        for environment in [Environment::Mac, Environment::Local, Environment::AwsIntel] {
            let error = environment.check_nested_vm().unwrap_err().to_string();
            assert!(error.contains("--on lab"), "{error}");
        }
    }
}
