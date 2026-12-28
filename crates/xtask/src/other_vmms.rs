//! The releases of Firecracker, Cloud Hypervisor and `virtiofsd` for the benchmarks.
//!
//! The versions and checksums are pinned. An upgrade requires only a change of the version and the
//! checksums in this file.

use std::path::PathBuf;

use crate::architecture::Architecture;
use crate::pinned_download::{ArchiveFormat, Asset, Contents, DownloadError};
use crate::process;

/// The version of Firecracker.
const FIRECRACKER_VERSION: &str = "v1.19.0";

/// The version of Cloud Hypervisor.
const CLOUD_HYPERVISOR_VERSION: &str = "v55.0";

/// The version of `virtiofsd`, which serves shared directories for Cloud Hypervisor.
const VIRTIOFSD_VERSION: &str = "v1.15.0";

/// Returns the installation directory for an architecture.
pub(crate) fn directory(architecture: Architecture) -> PathBuf {
    process::workspace_root()
        .join(".lab/vmms")
        .join(architecture.name())
}

/// Returns the files to download for an architecture.
fn assets(architecture: Architecture) -> Vec<Asset> {
    let mut assets = vec![
        firecracker(architecture),
        cloud_hypervisor(architecture, "cloud-hypervisor"),
        cloud_hypervisor(architecture, "ch-remote"),
    ];
    // There is no release for other architectures.
    if architecture == Architecture::X86_64 {
        assets.push(virtiofsd());
    }
    assets
}

/// Returns the archive of `virtiofsd`, which contains a static program.
fn virtiofsd() -> Asset {
    Asset {
        url: format!(
            "https://gitlab.com/-/project/21523468/uploads/6b2e3aa5a9eca867555753993fcaf407/\
             virtiofsd-{VIRTIOFSD_VERSION}.zip"
        ),
        sha256: "e31a0a22e811d30a24d528b7082f1b46ca2564cec1c4980d7c85306c717744c7",
        contents: Contents::Archive(
            ArchiveFormat::Zip,
            vec![(
                "target/x86_64-unknown-linux-musl/release/virtiofsd".to_owned(),
                "virtiofsd",
            )],
        ),
    }
}

/// Returns the archive of Firecracker, which contains the VMM and its jailer.
fn firecracker(architecture: Architecture) -> Asset {
    let release = format!("{FIRECRACKER_VERSION}-{}", architecture.name());
    let path = |program| format!("release-{release}/{program}-{release}");
    Asset {
        url: format!(
            "https://github.com/firecracker-microvm/firecracker/releases/download/\
             {FIRECRACKER_VERSION}/firecracker-{release}.tgz"
        ),
        sha256: match architecture {
            Architecture::X86_64 => {
                "400ed33374acad0ab938d0462bfcc4b86a972ea0ae36c8caaab2cf9dc9df5d4a"
            }
            Architecture::Aarch64 => {
                "73ff6d342a3a318c8c233325dbcbc422ee40713ea174d53c190bf76cd2f6d19d"
            }
        },
        contents: Contents::Archive(
            ArchiveFormat::TarGzip,
            vec![
                (path("firecracker"), "firecracker"),
                (path("jailer"), "jailer"),
            ],
        ),
    }
}

/// Returns a static program of Cloud Hypervisor.
fn cloud_hypervisor(architecture: Architecture, program: &'static str) -> Asset {
    let suffix = match architecture {
        Architecture::X86_64 => "",
        Architecture::Aarch64 => "-aarch64",
    };
    Asset {
        url: format!(
            "https://github.com/cloud-hypervisor/cloud-hypervisor/releases/download/\
             {CLOUD_HYPERVISOR_VERSION}/{program}-static{suffix}"
        ),
        sha256: match (program, architecture) {
            ("cloud-hypervisor", Architecture::X86_64) => {
                "ce7133bf535ed5a4e2a63ea1f26025445a5b1241f73ddfb81ff2fbcb2e803a59"
            }
            ("cloud-hypervisor", Architecture::Aarch64) => {
                "446de7552dacc83bc86d1137e7ffa7c2d204cdda4850eac4f2d2666d63c0f697"
            }
            (_, Architecture::X86_64) => {
                "2a77651c6a628a5a0edf9ec07b79a2996104577662489ec670ae65511f17ba69"
            }
            (_, Architecture::Aarch64) => {
                "b637ca7ecba7e1cbe020926a1137504ad59ff7936f005fe593a9d0353e8583fb"
            }
        },
        contents: Contents::Program(program),
    }
}

/// Downloads all releases for an architecture, and returns the installation directory.
pub(crate) fn fetch(architecture: Architecture) -> Result<PathBuf, DownloadError> {
    let programs = directory(architecture);
    for asset in assets(architecture) {
        asset.install(&programs)?;
    }
    Ok(programs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_asset_has_a_unique_checksum() {
        let mut checksums: Vec<_> = [Architecture::X86_64, Architecture::Aarch64]
            .into_iter()
            .flat_map(assets)
            .map(|asset| asset.sha256)
            .collect();
        assert!(checksums.iter().all(|checksum| checksum.len() == 64));
        checksums.sort_unstable();
        checksums.dedup();
        assert_eq!(checksums.len(), 7);
    }
}
