//! Paths of the guest images and programs on a lab host, and time limits and
//! terminals for programs, for tests.
//!
//! The kernel and the root file system have different names on each architecture. The tests use the
//! functions of this crate, and are the same on all architectures.
#![forbid(unsafe_code)]

mod conditions;
mod limited_reader;
mod programs;
#[cfg(target_os = "linux")]
mod terminal;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::{env, fs};

pub use conditions::{is_met_within, result_of, wait_until};
pub use limited_reader::LimitedReader;
pub use programs::{RunningProgram, end_of, output_of, run_program};
#[cfg(target_os = "linux")]
pub use terminal::open_terminal;

/// Returns the directory of all files for the tests.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn lab_directory() -> PathBuf {
    let Some(directory) = env::var_os("KILN_LAB_DIRECTORY") else {
        // Only tests use this crate, and they cannot continue.
        unreachable!("this test needs a lab host, which sets KILN_LAB_DIRECTORY");
    };
    directory.into()
}

/// Returns the path of the guest kernel in the format that all VMMs support.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn lab_kernel() -> PathBuf {
    lab_directory().join(match env::consts::ARCH {
        "aarch64" => "guest/Image-aarch64",
        _ => "guest/vmlinux-x86_64",
    })
}

/// Returns the path of the root file system, whose init program is `kiln-test-guest`.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn lab_root_disk() -> PathBuf {
    lab_directory().join(format!("guest/rootfs-{}.ext4", env::consts::ARCH))
}

/// Returns the path of a layer for container images. It contains `BusyBox` with links for its
/// applets in `/bin`, but no accounts.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn lab_image_layer() -> PathBuf {
    lab_directory().join(format!("guest/layer-{}.tar", env::consts::ARCH))
}

/// Returns the path of UEFI firmware: `CLOUDHV.fd` or `hypervisor-fw`. Only x86-64 hosts have it.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn firmware(name: &str) -> PathBuf {
    lab_directory().join("firmware").join(name)
}

/// Returns the path of the program `kiln`.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set.
#[must_use]
pub fn kiln_program() -> PathBuf {
    lab_directory().join("programs/kiln")
}

/// Returns a directory for each earlier release of Kiln that supports this architecture. It
/// contains the programs `kiln` and `kiln-agent` of the release.
///
/// # Panics
///
/// Panics if the environment variable `KILN_LAB_DIRECTORY` is not set, or if the directory of the
/// releases cannot be read.
#[must_use]
pub fn earlier_releases() -> Vec<PathBuf> {
    let directory = lab_directory().join("programs/earlier-releases");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) => unreachable!("{}: {error}", directory.display()),
    };
    entries.flatten().map(|entry| entry.path()).collect()
}

/// A PCI device of the host that a test uses. No other test uses the device before this value is
/// dropped, not even a test of another program.
#[derive(Debug)]
pub struct HostDevice {
    /// The address, such as `0000:01:00.0`.
    pub address: String,
    /// The locked file. The kernel releases the lock when the file is closed.
    _lock: File,
}

/// Returns the first PCI device that is bound to `vfio-pci`, once no other test uses it. Returns
/// `None` if the host has no such device.
///
/// # Panics
///
/// Panics if a file of the device cannot be locked.
#[must_use]
pub fn host_device() -> Option<HostDevice> {
    let entries = fs::read_dir("/sys/bus/pci/drivers/vfio-pci").ok()?;
    let mut names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
    // The directory also contains files such as `bind`.
    let address = names.find(|name| name.contains(':'))?;
    // The test programs have different directories for temporary files, so the lock is on a file of
    // the device.
    let path = Path::new("/sys/bus/pci/devices")
        .join(&address)
        .join("vendor");
    let locked = File::open(&path).and_then(|file| file.lock().map(|()| file));
    match locked {
        Ok(lock) => Some(HostDevice {
            address,
            _lock: lock,
        }),
        Err(error) => unreachable!("{}: {error}", path.display()),
    }
}
