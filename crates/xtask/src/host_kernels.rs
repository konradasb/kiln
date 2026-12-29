//! Tests on other host kernels than that of the lab host.
//!
//! `cargo xtask test --kernel 6.1` runs the usual tests in a VM on the lab host. The kernel of this
//! VM is the host kernel for the tests. The kernels are packages of Debian, pinned by their
//! checksums.
//!
//! Some tests need a newer kernel, or cannot pass in a VM. `expected_failures` lists them, and the
//! report at the end separates them from other failures. See decision 0257.

mod expected_failures;
mod test_log;
mod test_report;

use std::error::Error;
use std::path::PathBuf;

use clap::ValueEnum;

use crate::architecture::Architecture;
use crate::environment::{Environment, VmImage};
use crate::kvm_tests::{self, Instrumentation};
use crate::pinned_download::{Asset, Contents};
use crate::process;
use test_report::TestReport;

/// The directory for the packages and the images, relative to the workspace root.
const DIRECTORY: &str = ".lab/host-kernels";

/// The archive of all packages that Debian has ever published.
const ARCHIVE: &str = "https://snapshot.debian.org/archive";

/// The architecture of the packages.
const ARCHITECTURE: Architecture = Architecture::X86_64;

/// A Linux version of the host. The order is that of the releases.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, ValueEnum)]
pub(crate) enum HostKernel {
    /// The kernel of Debian 12.
    #[value(name = "6.1")]
    Linux6_1,
    /// The kernel of Debian 13.
    #[value(name = "6.12")]
    Linux6_12,
    /// The kernel with long-term support after that of Debian 13.
    #[value(name = "6.18")]
    Linux6_18,
    /// A recent kernel.
    #[value(name = "7.3")]
    Linux7_3,
}

/// The packages of a kernel.
struct Release {
    /// The name on the command line.
    name: &'static str,
    /// The version of the packages.
    version: &'static str,
    /// The archive, the time of its copy, and the directory of the packages in it.
    place: &'static str,
    /// The packages that Debian 13 lacks.
    packages: &'static [Package],
}

/// A package.
struct Package {
    /// The directory of the source package.
    source: &'static str,
    /// The file name.
    file: &'static str,
    /// The SHA-256 checksum in hexadecimal notation.
    sha256: &'static str,
}

/// The packages of Linux 6.1.
const LINUX_6_1: Release = Release {
    name: "6.1",
    version: "6.1.195-1",
    place: "debian-security/20261216T161039Z/pool/updates/main/l",
    packages: &[Package {
        source: "linux-signed-amd64",
        file: "linux-image-6.1.0-59-cloud-amd64_6.1.195-1_amd64.deb",
        sha256: "6bf5159b68a915ba02cfac2bc637a3ebc80dc68a37c4da92cb2e6cdad801f08f",
    }],
};

/// The packages of Linux 6.12.
const LINUX_6_12: Release = Release {
    name: "6.12",
    version: "6.12.122-1",
    place: "debian-security/20261216T150903Z/pool/updates/main/l",
    packages: &[Package {
        source: "linux-signed-amd64",
        file: "linux-image-6.12.122+deb13-cloud-amd64_6.12.122-1_amd64.deb",
        sha256: "6eb2c0723f3f45efc42ffdc17b030d323927eeead36f9fde107d7b640fa3a27c",
    }],
};

/// The packages of Linux 6.18.
const LINUX_6_18: Release = Release {
    name: "6.18",
    version: "6.18.15-1~bpo13+1",
    place: "debian/20260315T022902Z/pool/main/l",
    packages: &[
        Package {
            source: "linux",
            file: "linux-base-6.18.15+deb13-cloud-amd64_6.18.15-1~bpo13+1_amd64.deb",
            sha256: "4a39fb3c038cf4e6c6ca5efd1be2bb4a4d167c3a270375ade45235a90dadebba",
        },
        Package {
            source: "linux-signed-amd64",
            file: "linux-image-6.18.15+deb13-cloud-amd64_6.18.15-1~bpo13+1_amd64.deb",
            sha256: "5a507681ea8c978d02265a7fec2f02c9588fb48b54b7f71edc1059e86007f3ec",
        },
    ],
};

/// The packages of Linux 7.3.
const LINUX_7_3: Release = Release {
    name: "7.3",
    version: "7.3.8-1~bpo13+1",
    place: "debian/20261224T083628Z/pool/main/l",
    packages: &[
        Package {
            source: "linux-base",
            file: "linux-base_4.17~bpo13+1_all.deb",
            sha256: "9c1a30ccf8d94672d8a89425fe419d954096718527155fd58974bd1a1043c55f",
        },
        Package {
            source: "linux",
            file: "linux-base-7.3.8+deb13-cloud-amd64_7.3.8-1~bpo13+1_amd64.deb",
            sha256: "f854cde453ee1a011a3d50ecea0db2e85de69b47ff407842d9cd23cf439898d2",
        },
        Package {
            source: "linux",
            file: "linux-modules-7.3.8+deb13-cloud-amd64_7.3.8-1~bpo13+1_amd64.deb",
            sha256: "f2d943f38de6fb565e829e8c58df78b979ef298603ac72a1bdcb9c76c4642916",
        },
        Package {
            source: "linux-signed-amd64",
            file: "linux-binary-7.3.8+deb13-cloud-amd64_7.3.8-1~bpo13+1_amd64.deb",
            sha256: "c65e3f19a7fc0132d9feceab196e474d9c1a612d78afb83637b49d45837a0783",
        },
        Package {
            source: "linux-signed-amd64",
            file: "linux-image-7.3.8+deb13-cloud-amd64_7.3.8-1~bpo13+1_amd64.deb",
            sha256: "7ec9a8cc26974bb235f1b019a6f1588b66c73651f5202a217bcda299e3fdd838",
        },
    ],
};

impl HostKernel {
    /// Returns the packages.
    fn release(self) -> &'static Release {
        match self {
            Self::Linux6_1 => &LINUX_6_1,
            Self::Linux6_12 => &LINUX_6_12,
            Self::Linux6_18 => &LINUX_6_18,
            Self::Linux7_3 => &LINUX_7_3,
        }
    }
}

impl Release {
    /// Downloads the packages, and builds the image of a VM with this kernel if it is not current.
    /// Returns the directory of the image.
    fn build_image(&self) -> Result<PathBuf, Box<dyn Error>> {
        let directory = process::workspace_root().join(DIRECTORY);
        // With the version in the path, a new version does not use the image of the previous one.
        let directory = directory.join(self.version);
        let packages = directory.join("packages");
        for package in self.packages {
            package.asset(self.place).install(&packages)?;
        }
        let images = directory.join("image");
        let image = VmImage {
            name: &format!("host-linux-{}", self.name),
            architecture: ARCHITECTURE,
            kernel_packages: Some(&packages),
        };
        image.ensure_current(&images)?;
        Ok(images)
    }
}

impl Package {
    /// Returns the download from a directory of the archive.
    fn asset(&self, place: &str) -> Asset {
        Asset {
            url: format!("{ARCHIVE}/{place}/{}/{}", self.source, self.file),
            sha256: self.sha256,
            contents: Contents::Program(self.file),
        }
    }
}

/// Builds the tests, and runs them on the lab host in a VM for each of these kernels, one after
/// another. `arguments` are passed to each test binary.
///
/// Fails after the last kernel if a test has failed that `expected_failures` does not list.
pub(crate) fn test(
    environment: Environment,
    kernels: &[HostKernel],
    arguments: Vec<String>,
) -> Result<(), Box<dyn Error>> {
    environment.check_nested_vm()?;
    let mut images = Vec::new();
    for kernel in kernels {
        images.push((*kernel, kernel.release().build_image()?));
    }
    let job = kvm_tests::job(ARCHITECTURE, Instrumentation::None, arguments)?;
    let mut failed = Vec::new();
    for (kernel, image) in images {
        let name = kernel.release().name;
        println!("tests on Linux {}", kernel.release().version);
        let results = environment.results().join(format!("linux-{name}"));
        let outcome = environment.run_in_nested_vm(&job, &image, &results)?;
        let logs = results.join("test-logs");
        println!("results: {}", logs.display());
        let report = TestReport::read(kernel, &logs, outcome)?;
        print!("{report}");
        if report.has_unexpected_failures() {
            failed.push(name);
        }
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(format!("unexpected failures on Linux {}", failed.join(", ")).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kernel_has_the_packages_of_its_version() {
        for kernel in HostKernel::value_variants() {
            let release = kernel.release();
            let value = kernel.to_possible_value().unwrap();
            assert_eq!(value.get_name(), release.name);
            assert!(release.version.starts_with(&format!("{}.", release.name)));
            for package in release.packages {
                assert_eq!(package.sha256.len(), 64, "{}", package.file);
                let url = package.asset(release.place).url;
                assert!(url.starts_with("https://"), "{url}");
            }
            let image = release.packages.last().unwrap();
            assert!(image.file.starts_with("linux-image-"));
            assert!(image.file.contains(&format!("_{}_", release.version)));
        }
    }

    #[test]
    fn a_newer_kernel_is_greater() {
        assert!(HostKernel::value_variants().is_sorted());
    }
}
