//! Jobs on this Linux machine.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;

use super::job::{self, Job, Program};
use crate::process::{self, ProcessError};

/// The lab directory for jobs without privileges, relative to the workspace root.
const LAB_DIRECTORY: &str = ".lab/local";

/// The lab directory for privileged jobs. Tests also run as users who cannot access the home
/// directory of the developer.
const PRIVILEGED_LAB_DIRECTORY: &str = "/var/lib/kiln-lab";

/// Runs a job, and copies its results to the directory `results`.
pub(super) fn run(job: &Job, results: &Path) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let lab = match job.program {
        Program::PrivilegedScript(_) => Path::new(PRIVILEGED_LAB_DIRECTORY).to_owned(),
        Program::Script(_) | Program::Benchmark(_) => root.join(LAB_DIRECTORY),
    };
    let mut command = match job.program {
        Program::Script(script) => {
            let mut bash = Command::new("env");
            bash.args(job.assignments());
            bash.arg("bash").arg(root.join(script));
            bash
        }
        Program::PrivilegedScript(script) => {
            let user = process::output(Command::new("id").arg("-u"))?;
            let user = user.trim();
            create_privileged_directory(&lab, user)?;
            let last_processor = thread::available_parallelism()?.get().saturating_sub(1);
            let mut bash = as_root(user, "env");
            bash.arg(format!("KILN_LAB_DIRECTORY={}", lab.display()))
                .arg(format!("KILN_TEST_PROCESSORS=0-{last_processor}"))
                .args(job.assignments())
                .arg("bash")
                .arg(root.join(script));
            bash
        }
        Program::Benchmark(program) => Command::new(lab.join(program)),
    };
    fs::create_dir_all(&lab)?;
    for files in &job.files {
        files.copy_to(&lab)?;
    }
    let finished = process::run_in(&lab, command.args(&job.arguments));
    job::save_results(job, &lab, results)?;
    Ok(finished?)
}

/// Creates the lab directory for privileged jobs. The current user becomes its owner, and copies
/// the files without privileges.
fn create_privileged_directory(lab: &Path, user: &str) -> Result<(), ProcessError> {
    println!(
        "The tests run as root in {}, and change settings of this machine during the run. \
         CONTRIBUTING.md lists them.",
        lab.display()
    );
    let mut install = as_root(user, "install");
    install.args(["-d", "-m", "755", "-o", user]).arg(lab);
    process::run(&mut install)
}

/// Returns a command that runs a program as root. It uses `sudo` unless the current user, given by
/// number, is root.
fn as_root(user: &str, program: &str) -> Command {
    if user == "0" {
        return Command::new(program);
    }
    let mut sudo = Command::new("sudo");
    sudo.arg(program);
    sudo
}
