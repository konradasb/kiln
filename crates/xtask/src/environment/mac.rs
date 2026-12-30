//! An aarch64 Linux VM with KVM on a Mac with an M3 or later.
//!
//! The VM uses nested virtualization through Virtualization.framework. It has no network and
//! changes no settings of the Mac. It exists only while a job runs, and writes to a temporary copy
//! of its disk. `lab/mac-vm/` contains its launcher, and `lab/test-vm/` the sources of its image.
//! An exit to KVM takes about 33 µs in this VM, so it is not suitable for benchmarks.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use super::job::{self, Job, JobOutcome};
use super::job_share::JobShare;
use super::lock;
use super::vm_image::VmImage;
use crate::architecture::Architecture;
use crate::guest;
use crate::process;

/// The directory with the sources of the launcher, relative to the workspace root.
const SOURCES_DIRECTORY: &str = "lab/mac-vm";

/// The directory for the launcher and the image, relative to the workspace root.
const IMAGES_DIRECTORY: &str = ".lab/mac";

/// The directory for the files of one run, relative to the workspace root.
const RUN_DIRECTORY: &str = ".lab/mac-run";

/// The name of the file that is locked during a run.
const LOCK_NAME: &str = "kiln-test-vm.lock";

/// The time limit for the VM. `lab/test-scripts/run-tests.sh` limits each test binary to a shorter
/// time.
const TIME_LIMIT_S: u32 = 900;

/// Runs a job in the VM, and copies its results to the directory `results`.
pub(super) fn run(job: &Job, results: &Path) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let (sources, images) = (root.join(SOURCES_DIRECTORY), root.join(IMAGES_DIRECTORY));
    fs::create_dir_all(&images)?;
    build_launcher(&sources, &images)?;
    let image = VmImage {
        name: "mac",
        architecture: Architecture::Aarch64,
        kernel_packages: None,
    };
    image.ensure_current(&images)?;

    let _lock = lock::wait(LOCK_NAME)?;
    let run = root.join(RUN_DIRECTORY);
    // An interrupted run leaves its files behind.
    job::remove_directory(&run)?;
    let share = JobShare::create(run.join("share"), job, &[])?;
    for files in &job.files {
        files.copy_to(&share.path().join("lab"))?;
    }
    let finished = run_vm(&images, &run, &share);
    let outcome = share.save_results(job, results);
    job::remove_directory(&run)?;
    finished?;
    match outcome? {
        JobOutcome::Succeeded => Ok(()),
        JobOutcome::Failed => Err("the run in the VM failed".into()),
    }
}

/// Compiles the launcher if its source has changed. macOS requires an entitlement for programs that
/// create VMs, but not a certificate for the signature.
fn build_launcher(sources: &Path, images: &Path) -> Result<(), Box<dyn Error>> {
    let (source, launcher) = (sources.join("launch.swift"), images.join("launch"));
    let entitlements = sources.join("entitlements.plist");
    if !guest::is_older(&launcher, &[source.clone(), entitlements.clone()]) {
        return Ok(());
    }
    // The launcher gets its name last. After an interruption, the next run would otherwise use a
    // launcher without its entitlement.
    let unsigned = images.join("launch.unsigned");
    process::run(
        Command::new("swiftc")
            .args(["-O", "-o"])
            .args([&unsigned, &source]),
    )?;
    process::run(
        Command::new("codesign")
            .args(["--force", "--sign", "-", "--entitlements"])
            .args([&entitlements, &unsigned]),
    )?;
    Ok(fs::rename(&unsigned, &launcher)?)
}

/// Starts the VM, and waits for its end. `run` is the directory for the files of this run.
fn run_vm(images: &Path, run: &Path, share: &JobShare) -> Result<(), Box<dyn Error>> {
    // On APFS, the copy shares its blocks with the original.
    let disk = run.join("disk.ext4");
    fs::copy(images.join("disk.ext4"), &disk)?;

    process::run(
        Command::new(images.join("launch"))
            .args([images, &disk, share.path()])
            .arg(TIME_LIMIT_S.to_string()),
    )?;
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_launcher_without_a_signature_is_built_again() {
        let directory = std::env::temp_dir().join(format!("xtask-mac-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("launch.swift"), "print(1)\n").unwrap();
        let launcher = directory.join("launch");
        // The signature fails, because there is no file with the entitlement.
        build_launcher(&directory, &directory).unwrap_err();
        assert!(!launcher.exists());

        let entitlements = process::workspace_root().join(SOURCES_DIRECTORY);
        let entitlements = entitlements.join("entitlements.plist");
        fs::copy(entitlements, directory.join("entitlements.plist")).unwrap();
        build_launcher(&directory, &directory).unwrap();
        assert!(launcher.exists());
        fs::remove_dir_all(&directory).unwrap();
    }
}
