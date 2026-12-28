//! An aarch64 Linux VM with KVM on a Mac with an M3 or later.
//!
//! The VM uses nested virtualization through Virtualization.framework. It has no network and
//! changes no settings of the Mac. It exists only while a job runs, and writes to a temporary copy
//! of its disk. `lab/mac-vm/` contains its launcher and the files of its image. An exit to KVM
//! takes about 33 µs in this VM, so it is not suitable for benchmarks.

use std::env;
use std::error::Error;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;
use std::process::Command;

use super::job::{self, Job, Program};
use crate::guest;
use crate::process::{self, ProcessError};

/// The directory with the sources of the VM, relative to the workspace root.
const SOURCES_DIRECTORY: &str = "lab/mac-vm";

/// The directory for the launcher and the image, relative to the workspace root.
const IMAGES_DIRECTORY: &str = ".lab/mac";

/// The directory for the files of one run, relative to the workspace root.
const RUN_DIRECTORY: &str = ".lab/mac-run";

/// The file in the temporary directory of the user that is locked during a run.
const LOCK_NAME: &str = "kiln-test-vm.lock";

/// The time limit for the VM. `lab/test-scripts/run-tests.sh` limits each test binary to a shorter
/// time.
const TIME_LIMIT_S: u32 = 900;

/// Runs a job in the VM, and copies its results to the directory `results`.
///
/// The VM and the Mac share a directory with the subdirectories `lab` for the files of the job and
/// `results` for its results. `lab/mac-vm/run-job-as-init.sh` describes the other files.
pub(super) fn run(job: &Job, results: &Path) -> Result<(), Box<dyn Error>> {
    let (Program::Script(script) | Program::PrivilegedScript(script)) = job.program else {
        return Err("the VM on the Mac runs only scripts".into());
    };
    let root = process::workspace_root();
    let (sources, images) = (root.join(SOURCES_DIRECTORY), root.join(IMAGES_DIRECTORY));
    fs::create_dir_all(&images)?;
    build_launcher(&sources, &images)?;
    build_image(&sources, &images)?;

    let lock = env::temp_dir().join(LOCK_NAME);
    let _lock = wait_for_lock(&lock, || {
        println!("waiting for the end of another test VM on this Mac");
    })?;
    let run = root.join(RUN_DIRECTORY);
    // An interrupted run leaves its files behind.
    job::remove_directory(&run)?;
    let share = run.join("share");
    fs::create_dir_all(share.join("results"))?;
    for files in &job.files {
        files.copy_to(&share.join("lab"))?;
    }
    fs::copy(root.join(script), share.join("script.sh"))?;
    fs::write(share.join("arguments"), lines(&job.arguments))?;
    fs::write(share.join("variables"), lines(&job.assignments()))?;
    fs::write(share.join("result-names"), lines(job.results))?;

    let finished = run_in_vm(&images, &run);
    job::save_results(job, &share.join("results"), results)?;
    job::remove_directory(&run)?;
    finished
}

/// Locks a file until the result is dropped, or this process ends. Calls `on_wait` if another
/// process has locked it.
///
/// Two VMs with tests overload a Mac, and tests then exceed their time limits. The runs can come
/// from different worktrees, so the file is outside of them.
fn wait_for_lock(path: &Path, on_wait: impl FnOnce()) -> io::Result<File> {
    let file = File::create(path)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            on_wait();
            file.lock()?;
        }
        Err(TryLockError::Error(error)) => return Err(error),
    }
    Ok(file)
}

/// Returns a text with one word per line.
fn lines(words: &[impl AsRef<str>]) -> String {
    let lines = words.iter().map(|word| format!("{}\n", word.as_ref()));
    lines.collect()
}

/// Compiles the launcher if its source has changed. macOS requires an entitlement for programs that
/// create VMs, but not a certificate for the signature.
fn build_launcher(sources: &Path, images: &Path) -> Result<(), ProcessError> {
    let (source, launcher) = (sources.join("launch.swift"), images.join("launch"));
    let entitlements = sources.join("entitlements.plist");
    if !guest::is_older(&launcher, &[source.clone(), entitlements.clone()]) {
        return Ok(());
    }
    process::run(
        Command::new("swiftc")
            .args(["-O", "-o"])
            .args([&launcher, &source]),
    )?;
    process::run(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--entitlements"])
            .args([&entitlements, &launcher]),
    )
}

/// Builds the kernel, the initramfs and the disk of the VM if their sources have changed.
fn build_image(sources: &Path, images: &Path) -> Result<(), ProcessError> {
    let files = ["Dockerfile", "build.sh", "run-job-as-init.sh"].map(|name| sources.join(name));
    if !guest::is_older(&images.join("disk.ext4"), &files) {
        return Ok(());
    }
    let image = guest::build_image(sources, "mac")?;
    process::run(
        Command::new("docker")
            .args(["run", "--rm"])
            .args(["--volume", &format!("{}:/out", images.display())])
            .args([&image, "/build.sh", "/out"]),
    )
}

/// Starts the VM, and waits for its end. `run` is the directory for the files of this run.
fn run_in_vm(images: &Path, run: &Path) -> Result<(), Box<dyn Error>> {
    let share = run.join("share");
    // On APFS, the copy shares its blocks with the original.
    let disk = run.join("disk.ext4");
    fs::copy(images.join("disk.ext4"), &disk)?;

    process::run(
        Command::new(images.join("launch"))
            .args([images, &disk, &share])
            .arg(TIME_LIMIT_S.to_string()),
    )?;
    match fs::read_to_string(share.join("status")) {
        Ok(status) if status.trim() == "0" => Ok(()),
        Ok(_) => Err("the run in the VM failed".into()),
        Err(_) => Err("the VM stopped before the end of the run".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_run_waits_for_the_end_of_the_first() {
        let path = env::temp_dir().join(format!("kiln-lock-test-{}", std::process::id()));
        let mut first = Some(wait_for_lock(&path, || panic!("nothing holds the lock")).unwrap());
        let mut has_waited = false;
        let second = wait_for_lock(&path, || {
            has_waited = true;
            first.take();
        });
        second.unwrap();
        assert!(has_waited);
        fs::remove_file(&path).unwrap();
    }
}
