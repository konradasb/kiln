//! A VM with another Linux version on a lab host, in which Kiln runs its own VMs.
//!
//! The kernel of this VM is the host kernel for the job, so a lab host can test Kiln on kernels
//! that it does not run itself. Kiln also runs the VM, with nested virtualization.
//! `lab/nested-vm/` contains the VM, and `lab/test-vm/` the sources of its image. See decision
//! 0257.
//!
//! The files of a run are in one directory on the lab host, and its processes in one systemd scope.
//! A [`Guard`] removes both.

use std::error::Error;
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::guard::{self, Guard};
use super::host::Host;
use super::job::{self, Files, Job, JobOutcome};
use super::job_share::JobShare;
use super::{lock, vm_image};
use crate::process::{self, ProcessError};

/// The script that runs the VM, relative to the workspace root.
const SCRIPT: &str = "lab/nested-vm/run-vm.sh";

/// The spec of the VM, relative to the workspace root.
const SPEC: &str = "lab/nested-vm/vm.toml";

/// The directory for the files of a run, relative to the lab directory.
const DIRECTORY: &str = "nested-vm";

/// The directory that the VM shares with the lab host, relative to the lab directory.
const SHARE: &str = "nested-vm/share";

/// The directory with the results of the job, relative to the lab directory.
const RESULTS: &str = "nested-vm/share/results";

/// The systemd scope with all processes of a run.
const SCOPE: &str = "kiln-nested-vm.scope";

/// The local directory for the files of a run, relative to the workspace root.
const RUN_DIRECTORY: &str = ".lab/nested-vm-run";

/// The name of the lock file.
const LOCK_NAME: &str = "kiln-nested-test-vm.lock";

/// The time limit for the VM. On a processor with 4 slow cores, all tests took up to 20 minutes,
/// with a limit of 10 minutes for each test binary.
const TIME_LIMIT_S: u32 = 5400;

/// The time limit for each test binary. The tests of `kiln-vmm` with Linux guests exceeded 10
/// minutes on the same processor.
const BINARY_TIME_LIMIT: &str = "KILN_TEST_SECONDS=1200";

/// The time between two attempts to remove a run.
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// The number of attempts, over at least ten minutes.
const ATTEMPTS: u32 = 120;

/// Runs a job in a VM with this image, and copies its results to the directory `results`.
pub(super) fn run(
    host: &Host,
    job: &Job,
    image: &Path,
    results: &Path,
) -> Result<JobOutcome, Box<dyn Error>> {
    let lock = lock::wait(LOCK_NAME)?;
    let warning = "the test VM may still be running: repeat the task, which removes it first";
    let guard = Guard::start(&["remove-nested-vm"], warning, Some(lock))?;
    let finished = run_guarded(host, job, image, results);
    // The error of the run explains more than that of the guard, which has printed its own.
    let removed = guard.finish();
    job::remove_directory(&process::workspace_root().join(RUN_DIRECTORY))?;
    let outcome = finished?;
    removed?;
    Ok(outcome)
}

/// Runs a job while a guard exists.
fn run_guarded(
    host: &Host,
    job: &Job,
    image: &Path,
    results: &Path,
) -> Result<JobOutcome, Box<dyn Error>> {
    let root = process::workspace_root();
    let variables = [BINARY_TIME_LIMIT.to_owned()];
    let share = JobShare::create(root.join(RUN_DIRECTORY), job, &variables)?;
    host.check()?;
    // The guard of an earlier run could not reach the host, for example without a network.
    remove(host)?;
    host.copy(&job.files)?;
    let image = vm_image::FILES.map(|name| image.join(name));
    host.copy(&[
        Files::Directory {
            from: share.path().to_owned(),
            to: SHARE,
        },
        Files::Single {
            from: [&[root.join(SPEC)][..], &image].concat(),
            to: DIRECTORY,
        },
    ])?;
    let finished = host.run_script(Some(SCOPE), SCRIPT, &script_arguments(job), &[]);
    let copied = host.copy_back(RESULTS, &share.results());
    host.check()?;
    finished?;
    copied?;
    share.save_results(job, results)
}

/// Returns the arguments of the script: the time limit, and the directories with files of the job.
fn script_arguments(job: &Job) -> Vec<String> {
    let mut arguments = vec![TIME_LIMIT_S.to_string()];
    arguments.extend(job.files.iter().map(|files| files.destination().to_owned()));
    arguments
}

/// Runs the guard: waits until the task closes the pipe on the standard input, and removes its VM.
pub(super) fn guard(host: &Host) -> Result<(), Box<dyn Error>> {
    guard::wait_for_end_of_task();
    for _ in 1..ATTEMPTS {
        match remove(host) {
            Ok(()) => return Ok(()),
            Err(error) => guard::report(&format!("cannot remove the test VM yet: {error}")),
        }
        thread::sleep(RETRY_INTERVAL);
    }
    Ok(remove(host)?)
}

/// Ends all processes of a run, and removes its files.
fn remove(host: &Host) -> Result<(), ProcessError> {
    host.remove_run(SCOPE, DIRECTORY)
}

#[cfg(test)]
mod tests {
    use super::super::job::Program;
    use super::*;

    #[test]
    fn the_script_gets_the_directories_of_the_job() {
        let files = |to| Files::Single {
            from: Vec::new(),
            to,
        };
        let job = Job {
            files: vec![files("tests"), files("programs")],
            program: Program::PrivilegedScript("lab/test-scripts/run-tests.sh"),
            arguments: vec!["vsock".to_owned()],
            variables: &[],
            results: &["test-logs"],
        };
        assert_eq!(script_arguments(&job), ["5400", "tests", "programs"]);
    }

    #[test]
    fn all_files_of_a_run_are_in_one_directory() {
        for path in [SHARE, RESULTS] {
            assert!(Path::new(path).starts_with(DIRECTORY));
        }
    }
}
