//! The PCI devices of the host that a jailed VM uses with VFIO.
//!
//! Kiln finds the files of such a device through sysfs, which a jail does not contain. The jail gets
//! only the entries of sysfs that identify its devices, and the device nodes of VFIO for them. Both
//! are in file systems in memory, so they end with the jail and are never out of date.

use std::ffi::CStr;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use kiln_units::PciAddress;
use rustix::fs::{CWD, Dev, FileType, Mode, mknodat};
use rustix::mount::{MountFlags, mount, mount_remount};

use crate::root_directory::{character_device, give, make_directories, refused};
use crate::{JailError, JailUser};

/// The PCI devices in sysfs, on the host and in the jail.
const DEVICES: &str = "/sys/bus/pci/devices";

/// The directory with the device nodes of VFIO.
const NODES: &str = "/dev/vfio";

/// The device node of the interface with containers.
const CONTAINER: &str = "/dev/vfio/vfio";

/// The device node of iommufd.
const IOMMUFD: &str = "/dev/iommu";

/// The place of the device node of iommufd in a jail. [`IOMMUFD`] is a link to it, which leads
/// nowhere in a later jail without PCI devices.
const JAILED_IOMMUFD: &str = "/dev/vfio/iommu";

/// The mount point for the entries of sysfs.
const DESCRIPTIONS: &str = "/sys";

/// The mode of the root directory of a file system in memory, and its maximum size.
const IN_MEMORY: &CStr = c"mode=755,size=1m";

/// The files for the PCI devices of a jail.
#[derive(Debug, Default)]
pub(crate) struct PciDevices {
    /// The device nodes in the jail, all in [`NODES`], with their numbers.
    nodes: Vec<(PathBuf, Dev)>,
    /// The entries of the devices in sysfs.
    entries: Vec<Entry>,
}

/// The entry of a device in sysfs, as far as Kiln reads it.
#[derive(Debug, Eq, PartialEq)]
struct Entry {
    /// The address.
    address: PciAddress,
    /// The links, by name.
    links: Vec<(&'static str, PathBuf)>,
    /// The name of the device in VFIO, such as `vfio0`. Kernels before Linux 6.1 have none.
    vfio_name: Option<String>,
}

impl PciDevices {
    /// Finds the files for these devices on the host.
    ///
    /// # Errors
    ///
    /// Fails if a device does not exist. A device that is not ready for VFIO is no error here,
    /// because Kiln explains the cause when it creates the VM.
    pub(crate) fn find(addresses: &[PciAddress]) -> Result<Self, JailError> {
        let entries = addresses
            .iter()
            .map(|address| Entry::read(*address, Path::new(DEVICES)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut paths: Vec<_> = entries.iter().flat_map(Entry::nodes).collect();
        if !entries.is_empty() {
            paths.push(CONTAINER.into());
        }
        paths.sort_unstable();
        paths.dedup();
        let nodes = paths.into_iter().filter_map(|path| {
            let number = character_device(&path)?;
            Some((path, number))
        });
        let mut nodes: Vec<_> = nodes.collect();
        let iommufd = character_device(Path::new(IOMMUFD)).filter(|_| !entries.is_empty());
        nodes.extend(iommufd.map(|number| (JAILED_IOMMUFD.into(), number)));
        Ok(Self { nodes, entries })
    }

    /// Adds the files to the jail, whose root must already be that of this process.
    pub(crate) fn add(&self, user: JailUser) -> Result<(), JailError> {
        if self.entries.is_empty() {
            return Ok(());
        }
        mount_in_memory(Path::new(NODES))?;
        for (path, number) in &self.nodes {
            if let Some(directory) = path.parent() {
                make_directories(directory)?;
            }
            let rights = Mode::RUSR | Mode::WUSR;
            mknodat(CWD, path, FileType::CharacterDevice, rights, *number)
                .map_err(|error| refused("create the device", path, error.into()))?;
            give(path, user)?;
        }
        link(Path::new(JAILED_IOMMUFD), Path::new(IOMMUFD))?;
        let descriptions = Path::new(DESCRIPTIONS);
        mount_in_memory(descriptions)?;
        for entry in &self.entries {
            entry.write(Path::new(DEVICES))?;
        }
        let flags = in_memory_flags() | MountFlags::NODEV | MountFlags::RDONLY;
        mount_remount(descriptions, flags, IN_MEMORY)
            .map_err(|error| refused("mount", descriptions, error.into()))
    }
}

impl Entry {
    /// Reads the entry of a device.
    fn read(address: PciAddress, devices: &Path) -> Result<Self, JailError> {
        let directory = devices.join(address.to_string());
        if !directory.exists() {
            return Err(JailError::NoPciDevice { address });
        }
        let links = ["driver", "iommu_group"].into_iter().filter_map(|name| {
            let target = fs::read_link(directory.join(name)).ok()?;
            Some((name, target))
        });
        let names = fs::read_dir(directory.join("vfio-dev")).ok();
        let first = names.and_then(|mut names| names.next()?.ok());
        Ok(Self {
            address,
            links: links.collect(),
            vfio_name: first.and_then(|entry| entry.file_name().into_string().ok()),
        })
    }

    /// Returns the paths of the device nodes, which may not exist.
    fn nodes(&self) -> impl Iterator<Item = PathBuf> {
        let mut links = self.links.iter();
        let group = links.find(|(name, _)| *name == "iommu_group");
        let group = group.and_then(|(_, target)| target.file_name());
        let device = self.vfio_name.iter();
        let device = device.map(|name| Path::new(NODES).join("devices").join(name));
        group
            .map(|number| Path::new(NODES).join(number))
            .into_iter()
            .chain(device)
    }

    /// Writes the entry into a directory.
    fn write(&self, devices: &Path) -> Result<(), JailError> {
        let directory = devices.join(self.address.to_string());
        make_directories(&directory)?;
        for (name, target) in &self.links {
            // It exists already if the caller has named the device twice.
            link(target, &directory.join(name))?;
        }
        if let Some(name) = &self.vfio_name {
            make_directories(&directory.join("vfio-dev").join(name))?;
        }
        Ok(())
    }
}

/// Creates a symbolic link, unless the path exists already.
fn link(target: &Path, path: &Path) -> Result<(), JailError> {
    match symlink(target, path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result.map_err(|error| refused("create the link", path, error)),
    }
}

/// Mounts an empty file system in memory. The directory is created if it is missing.
fn mount_in_memory(path: &Path) -> Result<(), JailError> {
    make_directories(path)?;
    mount("tmpfs", path, "tmpfs", in_memory_flags(), IN_MEMORY)
        .map_err(|error| refused("mount", path, error.into()))
}

/// Returns the restrictions of the file systems in memory.
fn in_memory_flags() -> MountFlags {
    MountFlags::NOSUID | MountFlags::NOEXEC
}

#[cfg(test)]
mod tests {
    use std::process;

    use super::*;

    #[test]
    fn an_entry_keeps_what_identifies_the_device() {
        let root = std::env::temp_dir().join(format!("kiln-pci-devices-{}", process::id()));
        let address: PciAddress = "01:00.0".parse().unwrap();
        let host = root.join("host");
        let device = host.join("0000:01:00.0");
        fs::create_dir_all(device.join("vfio-dev/vfio3")).unwrap();
        fs::write(device.join("config"), "registers").unwrap();
        for (name, target) in [
            ("driver", "../../../bus/pci/drivers/vfio-pci"),
            ("iommu_group", "../../../kernel/iommu_groups/7"),
        ] {
            symlink(target, device.join(name)).unwrap();
        }
        let entry = Entry::read(address, &host).unwrap();
        let nodes: Vec<_> = entry.nodes().collect();
        assert_eq!(
            nodes,
            [
                Path::new("/dev/vfio/7"),
                Path::new("/dev/vfio/devices/vfio3")
            ]
        );
        let jail = root.join("jail");
        entry.write(&jail).unwrap();
        assert_eq!(Entry::read(address, &jail).unwrap(), entry);
        assert!(!jail.join("0000:01:00.0/config").exists());
        entry.write(&jail).unwrap();
        let other = "02:00.0".parse().unwrap();
        assert!(matches!(
            Entry::read(other, &host),
            Err(JailError::NoPciDevice { .. })
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
