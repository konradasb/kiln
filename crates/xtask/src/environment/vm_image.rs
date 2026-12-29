//! The images of the VMs in which tests run: a kernel, an initramfs and a disk with Debian.
//!
//! The VM on a Mac and the VM with another host kernel on a lab host have the same system. Only the
//! architecture and the kernel differ. `lab/test-vm/` contains the sources.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use crate::architecture::Architecture;
use crate::guest;
use crate::process::{self, ProcessError};

/// The directory with the sources, relative to the workspace root.
const SOURCES_DIRECTORY: &str = "lab/test-vm";

/// The names of the files of an image. The build writes the disk last.
pub(super) const FILES: [&str; 3] = ["kernel", "initramfs", "disk.ext4"];

/// An image to build.
#[derive(Debug)]
pub(crate) struct VmImage<'path> {
    /// The name, which is a part of the name of the container image.
    pub(crate) name: &'path str,
    /// The architecture.
    pub(crate) architecture: Architecture,
    /// The directory with the Debian packages of the kernel. By default, the kernel is that of the
    /// distribution.
    pub(crate) kernel_packages: Option<&'path Path>,
}

impl VmImage<'_> {
    /// Builds the image in this directory, if its sources have changed.
    pub(crate) fn ensure_current(&self, images: &Path) -> Result<(), ProcessError> {
        let sources = process::workspace_root().join(SOURCES_DIRECTORY);
        let files = ["Dockerfile", "build.sh", "run-job-as-init.sh"];
        let files: Vec<PathBuf> = files.iter().map(|name| sources.join(name)).collect();
        let [.., disk] = FILES;
        if !guest::is_older(&images.join(disk), &files) {
            return Ok(());
        }
        fs::create_dir_all(images).map_err(|source| cannot_create(images, source))?;
        let platform = format!("linux/{}", self.architecture.go_name());
        let tag = format!("kiln-{}-toolchain", self.name);
        let mut build = Command::new("docker");
        build.args(["build", "--quiet", "--platform", &platform, "--tag", &tag]);
        if let Some(packages) = self.kernel_packages {
            build.args(["--build-context", &format!("kernel={}", packages.display())]);
        }
        process::run(build.arg(&sources))?;
        process::run(
            Command::new("docker")
                .args(["run", "--rm", "--platform", &platform])
                .args(["--volume", &format!("{}:/out", images.display())])
                .args([&tag, "/build.sh", "/out"]),
        )
    }
}

/// Returns the error of a directory that could not be created.
fn cannot_create(directory: &Path, source: io::Error) -> ProcessError {
    ProcessError::Start {
        command: format!("mkdir {}", directory.display()),
        source,
    }
}
