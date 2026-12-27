//! UEFI firmware for the tests with KVM.
//!
//! Kiln contains no firmware. The projects of Cloud Hypervisor publish two builds that need no
//! emulated chipset: one of EDK2, and a small one in Rust. The versions and checksums are pinned.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use crate::architecture::Architecture;
use crate::pinned_download::{Asset, Contents};
use crate::process;

/// Returns the firmware for x86-64.
fn assets() -> [Asset; 2] {
    [
        Asset {
            url: "https://github.com/cloud-hypervisor/edk2/releases/download/ch-97eeb7b09/\
                  CLOUDHV.fd"
                .to_owned(),
            sha256: "dc2fc8f0e43b96712d9fccc52a3a590769606412b3e1bc911d217addd3bef624",
            contents: Contents::Program("CLOUDHV.fd"),
        },
        Asset {
            url: "https://github.com/cloud-hypervisor/rust-hypervisor-firmware/releases/download/\
                  0.5.0/hypervisor-fw"
                .to_owned(),
            sha256: "4a0a1e977368f6b15d2198a216bdedf9a350bf5e5ae07e29e695373ec16ad958",
            contents: Contents::Program("hypervisor-fw"),
        },
    ]
}

/// Downloads the firmware for an architecture, and returns its directory. The directory is empty on
/// aarch64, where Kiln supports no firmware.
pub(crate) fn fetch(architecture: Architecture) -> Result<PathBuf, Box<dyn Error>> {
    let directory = process::workspace_root()
        .join(".lab/firmware")
        .join(architecture.name());
    fs::create_dir_all(&directory)?;
    if architecture == Architecture::X86_64 {
        for asset in assets() {
            asset.install(&directory)?;
        }
    }
    Ok(directory)
}
