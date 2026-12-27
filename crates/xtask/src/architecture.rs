//! The supported processor architectures.

use clap::ValueEnum;
use serde::Deserialize;

/// A supported processor architecture.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, ValueEnum)]
pub(crate) enum Architecture {
    /// 64-bit x86, from Intel or AMD.
    #[serde(rename = "x86_64")]
    #[value(name = "x86_64")]
    X86_64,
    /// 64-bit Arm.
    #[serde(rename = "aarch64")]
    #[value(name = "aarch64")]
    Aarch64,
}

impl Architecture {
    /// Returns the architecture of this machine.
    pub(crate) fn of_this_machine() -> Self {
        if cfg!(target_arch = "aarch64") {
            Self::Aarch64
        } else {
            Self::X86_64
        }
    }

    /// Returns the name in Linux and Rust.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }

    /// Returns the name in Go.
    pub(crate) fn go_name(self) -> &'static str {
        match self {
            Self::X86_64 => "amd64",
            Self::Aarch64 => "arm64",
        }
    }

    /// Returns the file name of the kernel for the benchmarks, which all VMMs can boot.
    pub(crate) fn kernel_file(self) -> &'static str {
        match self {
            Self::X86_64 => "vmlinux-x86_64",
            Self::Aarch64 => "Image-aarch64",
        }
    }

    /// Returns the file name of the root file system.
    pub(crate) fn root_filesystem_file(self) -> &'static str {
        match self {
            Self::X86_64 => "rootfs-x86_64.ext4",
            Self::Aarch64 => "rootfs-aarch64.ext4",
        }
    }

    /// Returns the names of all guest files for the tests.
    pub(crate) fn guest_files(self) -> &'static [&'static str] {
        match self {
            Self::X86_64 => &[
                "vmlinux-x86_64",
                "bzImage-x86_64",
                "rootfs-x86_64.ext4",
                "layer-x86_64.tar",
            ],
            Self::Aarch64 => &["Image-aarch64", "rootfs-aarch64.ext4", "layer-aarch64.tar"],
        }
    }

    /// Returns the Rust target for the fuzz targets. libFuzzer resolves functions at run time,
    /// which is not possible in a static program.
    pub(crate) fn fuzz_target(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-linux-gnu",
            Self::Aarch64 => "aarch64-unknown-linux-gnu",
        }
    }

    /// Returns the Rust target for static binaries.
    pub(crate) fn target(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-linux-musl",
            Self::Aarch64 => "aarch64-unknown-linux-musl",
        }
    }
}
