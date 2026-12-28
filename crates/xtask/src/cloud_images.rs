//! Tests Kiln with the official cloud images of common Linux distributions, which boot through UEFI
//! firmware.
//!
//! `cargo xtask distributions` starts the kernel of a distribution directly, with a disk that
//! Docker builds. This task instead uses the image that a distribution publishes, with its
//! partitions, its boot loader and its kernel arguments. The images have no guest agent, so
//! `cloud-init` installs it from a second disk. The task downloads the latest images, which is the
//! reason that it is not part of `cargo xtask test`.

mod download;
mod seed_disk;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use clap::builder::PossibleValuesParser;

use crate::architecture::Architecture;
use crate::build;
use crate::environment::{Environment, Files, Job, Program};
use crate::firmware;
use crate::process;

/// The directory with the configuration for `cloud-init`, relative to the workspace root.
const SOURCES_DIRECTORY: &str = "guest/cloud-images";

/// The systemd unit of the guest agent, relative to the workspace root.
const AGENT_UNIT: &str = "release/packages/kiln-agent.service";

/// The directory for the images, relative to the workspace root.
const IMAGES_DIRECTORY: &str = ".lab/cloud-images";

/// A cloud image for x86-64 in the format qcow2.
struct CloudImage {
    /// The name on the command line, which is that of the distribution in `cargo xtask
    /// distributions`.
    name: &'static str,
    /// The URL of the directory with the image.
    directory: &'static str,
    /// The file with the checksums in this directory.
    checksums: &'static str,
    /// The name of the image. `*` stands for a version that changes with each image.
    file: &'static str,
}

/// The images. Each of them contains `cloud-init`.
const IMAGES: [CloudImage; 9] = [
    CloudImage {
        name: "debian-13",
        directory: "https://cloud.debian.org/images/cloud/trixie/latest",
        checksums: "SHA512SUMS",
        file: "debian-13-generic-amd64.qcow2",
    },
    CloudImage {
        name: "ubuntu-24.04",
        directory: "https://cloud-images.ubuntu.com/releases/noble/release",
        checksums: "SHA256SUMS",
        file: "ubuntu-24.04-server-cloudimg-amd64.img",
    },
    CloudImage {
        name: "ubuntu-26.04",
        directory: "https://cloud-images.ubuntu.com/releases/resolute/release",
        checksums: "SHA256SUMS",
        file: "ubuntu-26.04-server-cloudimg-amd64.img",
    },
    CloudImage {
        name: "fedora-44",
        directory: "https://dl.fedoraproject.org/pub/fedora/linux/releases/44/Cloud/x86_64/images",
        checksums: "Fedora-Cloud-44-1.7-x86_64-CHECKSUM",
        file: "Fedora-Cloud-Base-Generic-44-1.7.x86_64.qcow2",
    },
    CloudImage {
        name: "rocky-9",
        directory: "https://dl.rockylinux.org/pub/rocky/9/images/x86_64",
        checksums: "Rocky-9-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
        file: "Rocky-9-GenericCloud-Base.latest.x86_64.qcow2",
    },
    CloudImage {
        name: "rocky-10",
        directory: "https://dl.rockylinux.org/pub/rocky/10/images/x86_64",
        checksums: "Rocky-10-GenericCloud-Base.latest.x86_64.qcow2.CHECKSUM",
        file: "Rocky-10-GenericCloud-Base.latest.x86_64.qcow2",
    },
    CloudImage {
        name: "amazon-2023",
        directory: "https://cdn.amazonlinux.com/al2023/os-images/latest/kvm",
        checksums: "SHA256SUMS",
        file: "al2023-kvm-*-kernel-6.1-x86_64.xfs.gpt.qcow2",
    },
    CloudImage {
        name: "opensuse-16.1",
        directory: "https://download.opensuse.org/distribution/leap/16.1/appliances",
        checksums: "Leap-16.1-Minimal-VM.x86_64-Cloud.qcow2.sha256",
        file: "Leap-16.1-Minimal-VM.x86_64-Cloud.qcow2",
    },
    CloudImage {
        name: "arch",
        directory: "https://geo.mirror.pkgbuild.com/images/latest",
        checksums: "Arch-Linux-x86_64-cloudimg.qcow2.SHA256",
        file: "Arch-Linux-x86_64-cloudimg.qcow2",
    },
];

/// The images to test.
#[derive(Args, Debug)]
pub(crate) struct Options {
    /// Names of the distributions [default: all].
    #[arg(value_parser = PossibleValuesParser::new(IMAGES.map(|image| image.name)))]
    names: Vec<String>,
}

/// Downloads the images, and tests them.
pub(crate) fn run(environment: Environment, options: &Options) -> Result<(), Box<dyn Error>> {
    environment.check_tests()?;
    let architecture = environment.architecture()?;
    if architecture != Architecture::X86_64 {
        return Err("cloud images need UEFI firmware, which Kiln supports only on x86-64".into());
    }
    let directory = process::workspace_root().join(IMAGES_DIRECTORY);
    fs::create_dir_all(&directory)?;
    let images = select(&options.names);
    let mut files = vec![write_seed_disk(architecture, &directory)?];
    for image in &images {
        files.push(download::fetch(image, &directory)?);
    }
    let names = images.iter().map(|image| image.name.to_owned());
    environment.run(&[Job {
        files: vec![
            Files::Single {
                from: files,
                to: "cloud-images",
            },
            Files::Single {
                from: vec![firmware::fetch(architecture)?.join("CLOUDHV.fd")],
                to: "firmware",
            },
            Files::Single {
                from: vec![build::release(architecture, "kiln")?],
                to: "programs",
            },
        ],
        program: Program::PrivilegedScript("lab/test-scripts/try-distributions.sh"),
        arguments: ["firmware".to_owned()].into_iter().chain(names).collect(),
        variables: &[],
        results: &["cloud-image-logs"],
    }])
}

/// Returns the images with the requested names, or all if none is requested.
fn select(requested: &[String]) -> Vec<&'static CloudImage> {
    let is_selected = |image: &&CloudImage| {
        requested.is_empty() || requested.iter().any(|name| name == image.name)
    };
    IMAGES.iter().filter(is_selected).collect()
}

/// Writes the disk from which `cloud-init` installs the guest agent, and returns its path.
fn write_seed_disk(
    architecture: Architecture,
    directory: &Path,
) -> Result<PathBuf, Box<dyn Error>> {
    let root = process::workspace_root();
    let sources = root.join(SOURCES_DIRECTORY);
    let image = seed_disk::image(&[
        (
            "kiln-agent",
            fs::read(build::release(architecture, "kiln-agent")?)?,
        ),
        ("kiln-agent.service", fs::read(root.join(AGENT_UNIT))?),
        ("meta-data", fs::read(sources.join("meta-data"))?),
        ("user-data", fs::read(sources.join("user-data"))?),
        ("vendor-data", fs::read(sources.join("vendor-data"))?),
    ])?;
    let path = directory.join("seed.iso");
    fs::write(&path, image)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_images_are_selected_once() {
        let select = |requested: &[&str]| -> Vec<_> {
            let requested: Vec<_> = requested.iter().map(|name| (*name).to_owned()).collect();
            let images = super::select(&requested).into_iter();
            images.map(|image| image.name).collect()
        };
        assert_eq!(select(&[]), IMAGES.map(|image| image.name));
        assert_eq!(select(&["rocky-10", "rocky-10"]), ["rocky-10"]);
    }

    #[test]
    fn the_guide_lists_each_image() {
        let guide = process::workspace_root().join("docs/firmware.md");
        let guide = fs::read_to_string(guide).unwrap();
        for image in &IMAGES {
            assert!(
                guide.contains(&format!("`{}`", image.name)),
                "{}",
                image.name
            );
        }
    }
}
