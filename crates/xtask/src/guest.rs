//! Builds the kernel and the root file system of the guest for tests and benchmarks. The builds run
//! in containers, so they also work on macOS.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::architecture::Architecture;
use crate::build;
use crate::process::{self, ProcessError};

/// The directory for the guest files, relative to the workspace root.
pub(crate) const GUEST_DIRECTORY: &str = ".lab/guest";

/// Builds the root file system, and also the kernel if it is not current.
pub(crate) fn build(architecture: Architecture) -> Result<(), ProcessError> {
    ensure_kernel(architecture)?;
    let root = process::workspace_root();
    build_root_filesystem(architecture, root, &root.join(GUEST_DIRECTORY))
}

/// Returns the paths of guest files with these names.
pub(crate) fn files(names: &[&str]) -> Vec<PathBuf> {
    let directory = process::workspace_root().join(GUEST_DIRECTORY);
    names.iter().map(|name| directory.join(name)).collect()
}

/// Builds the guest files that do not exist or whose sources have changed. Without this check,
/// tests would use an old guest agent.
pub(crate) fn ensure_current(architecture: Architecture) -> Result<(), ProcessError> {
    ensure_kernel(architecture)?;
    let root = process::workspace_root();
    let image = root
        .join(GUEST_DIRECTORY)
        .join(architecture.root_filesystem_file());
    let sources = [
        build::release(architecture, "kiln-test-guest")?,
        build::release(architecture, "kiln-agent")?,
        root.join("guest/rootfs/build.sh"),
        root.join("guest/rootfs/Dockerfile"),
    ];
    if is_older(&image, &sources) {
        return build(architecture);
    }
    Ok(())
}

/// Returns whether a file does not exist, or was written before one of its sources.
pub(crate) fn is_older(file: &Path, sources: &[PathBuf]) -> bool {
    let modified = |path: &Path| fs::metadata(path).and_then(|metadata| metadata.modified());
    let Ok(written) = modified(file) else {
        return true;
    };
    sources
        .iter()
        .any(|source| modified(source).is_ok_and(|changed| changed > written))
}

/// Builds the kernel if it does not exist or if its sources have changed.
pub(crate) fn ensure_kernel(architecture: Architecture) -> Result<(), ProcessError> {
    let root = process::workspace_root();
    let guest = root.join(GUEST_DIRECTORY);
    fs::create_dir_all(&guest).map_err(|source| ProcessError::Start {
        command: format!("mkdir {}", guest.display()),
        source,
    })?;
    // The build writes these files last, so their existence proves that it was complete.
    let files = [
        architecture.kernel_file(),
        &format!("config-{}", architecture.name()),
    ];
    let sources = files_in(&root.join("guest/kernel"))?;
    if files
        .iter()
        .all(|file| !is_older(&guest.join(file), &sources))
    {
        return Ok(());
    }
    build_kernel(architecture, root, &guest)
}

/// Returns the files in a directory and its subdirectories.
fn files_in(directory: &Path) -> Result<Vec<PathBuf>, ProcessError> {
    let unreadable = |source| ProcessError::Start {
        command: format!("ls {}", directory.display()),
        source,
    };
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        if path.is_dir() {
            files.extend(files_in(&path)?);
        } else {
            files.push(path);
        }
    }
    Ok(files)
}

/// Builds the kernel. This takes a few minutes.
fn build_kernel(architecture: Architecture, root: &Path, guest: &Path) -> Result<(), ProcessError> {
    let image = build_image(&root.join("guest/kernel"), "kernel")?;
    process::run(
        Command::new("docker")
            .args(["run", "--rm", "--env", "DOWNLOADS=/out"])
            // Otherwise, the kernel contains the time of the build and the ID of the container, so
            // two builds differ.
            .args(["--env", "KBUILD_BUILD_TIMESTAMP=1970-01-01"])
            .args(["--env", "KBUILD_BUILD_USER=kiln", "--env", "KBUILD_BUILD_HOST=kiln"])
            .args([
                "--volume",
                &format!("{}:/kernel:ro", root.join("guest/kernel").display()),
            ])
            .args(["--volume", &format!("{}:/out", guest.display())])
            .args([&image, "/kernel/build.sh", architecture.name(), "/out"]),
    )
}

/// Builds the root file system with the current versions of `kiln-test-guest` and the guest agent.
fn build_root_filesystem(
    architecture: Architecture,
    root: &Path,
    guest: &Path,
) -> Result<(), ProcessError> {
    let init = build::release(architecture, "kiln-test-guest")?;
    let agent = build::release(architecture, "kiln-agent")?;
    let image = build_image(&root.join("guest/rootfs"), "rootfs")?;
    process::run(
        Command::new("docker")
            .args(["run", "--rm"])
            .args([
                "--volume",
                &format!("{}:/rootfs:ro", root.join("guest/rootfs").display()),
            ])
            .args(["--volume", &format!("{}:/init:ro", init.display())])
            .args(["--volume", &format!("{}:/agent:ro", agent.display())])
            .args(["--volume", &format!("{}:/out", guest.display())])
            .args([
                &image,
                "/rootfs/build.sh",
                architecture.name(),
                "/init",
                "/agent",
                "/out",
            ]),
    )
}

/// Builds the container image from the `Dockerfile` in a directory for the architecture of this
/// machine, and returns its tag.
pub(crate) fn build_image(directory: &Path, name: &str) -> Result<String, ProcessError> {
    let platform = match std::env::consts::ARCH {
        "aarch64" => "linux/arm64",
        _ => "linux/amd64",
    };
    let tag = format!("kiln-{name}-toolchain");
    process::run(
        Command::new("docker")
            .args(["build", "--quiet", "--platform", platform, "--tag", &tag])
            .arg(directory),
    )?;
    Ok(tag)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn a_file_is_older_than_a_changed_source() {
        let directory = TestDirectory::new("guest");
        let create = |name: &str, age_s| {
            let path = directory.join(name);
            let written = SystemTime::now() - Duration::from_secs(age_s);
            let file = fs::File::create(&path).unwrap();
            file.set_modified(written).unwrap();
            path
        };
        let (old, image, new) = (create("old", 30), create("image", 20), create("new", 10));
        assert!(!is_older(&image, std::slice::from_ref(&old)));
        assert!(is_older(&image, &[old.clone(), new]));
        assert!(is_older(&directory.join("missing"), &[old]));
    }
}
