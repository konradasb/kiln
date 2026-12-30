//! Builds the files of a release: the programs, also for macOS, a small example guest, the
//! packages for Linux distributions and Homebrew, and the SDKs for Python and TypeScript. See
//! decision 0077.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use clap::ValueEnum;

use crate::architecture::Architecture;
use crate::build;
use crate::guest::{self, GUEST_DIRECTORY};
use crate::node_package;
use crate::process;

/// The directory for the release files, relative to the workspace root.
pub(crate) const RELEASE_DIRECTORY: &str = ".lab/release";

/// The directory for the inputs of the packing script, relative to the workspace root.
const PARTS_DIRECTORY: &str = ".lab/release-parts";

/// The directory for the program for macOS, relative to the inputs of the packing script.
const MACOS_PART: &str = "macos-aarch64";

/// The directory for the source of the guest kernel, relative to the inputs of the packing script.
const KERNEL_SOURCE_PART: &str = "kiln-kernel-source";

/// Which files a release has in addition to those for each architecture.
enum Extent<'program> {
    /// The program for macOS at this path, and the source of the guest kernel.
    Complete {
        /// The program `kiln` for macOS.
        macos_program: &'program Path,
    },
    /// None, for a test of the files for one architecture.
    OneArchitecture,
}

/// Builds all files of a release.
pub(crate) fn pack_all() -> Result<(), Box<dyn Error>> {
    let program = build::release_for_macos()?;
    let extent = Extent::Complete {
        macos_program: &program,
    };
    pack(Architecture::value_variants(), &extent)
}

/// Builds the files of a release for hosts with this architecture.
pub(crate) fn pack_for(architecture: Architecture) -> Result<(), Box<dyn Error>> {
    pack(&[architecture], &Extent::OneArchitecture)
}

/// Builds the parts for these architectures, and packs them in a container. The Homebrew formula
/// requires both architectures and the program for macOS, and the packages require the architecture
/// of this machine.
fn pack(architectures: &[Architecture], extent: &Extent<'_>) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let (parts, out) = (root.join(PARTS_DIRECTORY), root.join(RELEASE_DIRECTORY));
    // Remove files of other versions. Otherwise, they would become part of this release.
    for directory in [&parts, &out] {
        if directory.exists() {
            fs::remove_dir_all(directory)?;
        }
        fs::create_dir_all(directory)?;
    }
    for architecture in architectures {
        build_parts(*architecture, &parts.join(architecture.name()))?;
    }
    if let Extent::Complete { macos_program } = extent {
        fs::create_dir(parts.join(MACOS_PART))?;
        fs::copy(macos_program, parts.join(MACOS_PART).join("kiln"))?;
        copy_kernel_source(&parts.join(KERNEL_SOURCE_PART))?;
    }
    for file in ["LICENSE", "NOTICE"] {
        fs::copy(root.join(file), parts.join(file))?;
    }
    process::run(
        Command::new("uv")
            .args(["build", "--quiet", "--wheel", "--no-create-gitignore"])
            .arg("--out-dir")
            .arg(&out)
            .arg(root.join("sdk/python")),
    )?;
    node_package::install_tools()?;
    process::run(
        Command::new("npm")
            .args(["pack", "--silent", "--pack-destination"])
            .arg(&out)
            .arg(root.join(node_package::PACKAGE_DIRECTORY)),
    )?;
    let directory = root.join("release");
    let image = guest::build_image(&directory, "release")?;
    process::run(
        Command::new("docker")
            .args(["run", "--rm"])
            .args(["--volume", &format!("{}:/release:ro", directory.display())])
            .args(["--volume", &format!("{}:/parts:ro", parts.display())])
            .args(["--volume", &format!("{}:/out", out.display())])
            .args([&image, "/release/pack.sh", "/parts", "/out"]),
    )?;
    println!("release files: {}", out.display());
    Ok(())
}

/// Copies the source of the guest kernel, the patches and the build scripts to a directory. The
/// licence of the kernel (GPL-2.0) requires them next to the program.
fn copy_kernel_source(directory: &Path) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    fs::create_dir(directory)?;
    process::run(
        Command::new("cp")
            .arg("-R")
            .arg(root.join("guest/kernel"))
            .arg(directory.join("build")),
    )?;
    let versions = fs::read_to_string(root.join("guest/kernel/kernel.env"))?;
    let version = versions
        .lines()
        .find_map(|line| line.strip_prefix("LINUX_VERSION="))
        .ok_or("guest/kernel/kernel.env has no LINUX_VERSION")?;
    let archive = format!("linux-{version}.tar.xz");
    let downloaded = root.join(GUEST_DIRECTORY).join(&archive);
    fs::copy(&downloaded, directory.join(&archive)).map_err(|error| {
        format!(
            "cannot copy {}, which the kernel build downloads: {error}",
            downloaded.display()
        )
    })?;
    Ok(())
}

/// Builds the programs and the guest kernel for an architecture, and copies them to a directory.
fn build_parts(architecture: Architecture, directory: &Path) -> Result<(), Box<dyn Error>> {
    guest::ensure_kernel(architecture)?;
    let guest = process::workspace_root().join(GUEST_DIRECTORY);
    let config = format!("config-{}", architecture.name());
    fs::create_dir_all(directory)?;
    for (part, source) in [
        ("kiln", build::release(architecture, "kiln")?),
        ("kiln-agent", build::release(architecture, "kiln-agent")?),
        ("vmlinux", guest.join(architecture.kernel_file())),
        ("config", guest.join(config)),
    ] {
        fs::copy(source, directory.join(part))?;
    }
    Ok(())
}
