//! The open files of a device of the host.
//!
//! VFIO has two interfaces. The newer one has a file for each device, and iommufd for the memory.
//! The older one has a file for each IOMMU group, and a container for the memory. Kiln prefers the
//! newer one, and uses the older one if the kernel lacks the other.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_units::PciAddress;

use crate::VfioFilesError;

/// The PCI devices of the host in sysfs.
const DEVICES: &str = "/sys/bus/pci/devices";

/// The file of iommufd.
const IOMMUFD: &str = "/dev/iommu";

/// The file of the older interface for the memory.
const CONTAINER: &str = "/dev/vfio/vfio";

/// The open files of a device of the host.
#[derive(Clone, Debug)]
pub struct HostDeviceFiles {
    /// The address of the device.
    pub address: PciAddress,
    /// The file of the device in `/dev/vfio/devices`. With the older interface, the file of its
    /// IOMMU group in `/dev/vfio`.
    pub device: Arc<File>,
    /// The file for the memory that the device can access: `/dev/iommu`, or `/dev/vfio/vfio` with
    /// the older interface. The devices of a VM share it.
    pub memory: Arc<File>,
    /// The number of the IOMMU group, with the older interface.
    pub group: Option<u32>,
}

impl HostDeviceFiles {
    /// Opens the files of several devices of one VM.
    ///
    /// # Errors
    ///
    /// Fails if a device does not exist, is not bound to a VFIO driver, has no IOMMU, or is in use.
    pub fn open(addresses: &[PciAddress]) -> Result<Vec<Self>, VfioFilesError> {
        let mut opened: Vec<Self> = Vec::with_capacity(addresses.len());
        for address in addresses {
            let files = Self::open_one(*address, Path::new(DEVICES), &opened)?;
            opened.push(files);
        }
        Ok(opened)
    }

    /// Opens the files of a device. `others` are those of the other devices of the VM, which
    /// have the same iommufd or container.
    fn open_one(
        address: PciAddress,
        devices: &Path,
        others: &[Self],
    ) -> Result<Self, VfioFilesError> {
        let directory = devices.join(address.to_string());
        if !directory.exists() {
            return Err(VfioFilesError::NotFound { address });
        }
        let own_file = own_file(&directory);
        let group = link_target(&directory.join("iommu_group"));
        let group = group.and_then(|name| name.parse().ok());
        // A driver of VFIO for a particular device, such as `mlx5_vfio_pci`, has another name. All
        // of them register the device with VFIO since Linux 6.1.
        let driver = link_target(&directory.join("driver"));
        let is_bound = directory.join("vfio-dev").exists() || driver.as_deref() == Some("vfio-pci");
        if !is_bound {
            return Err(VfioFilesError::NotBound { address, driver });
        }
        let open = |path: &str| open(address, path);
        let (device, memory, group) = match (own_file, group) {
            (Some(path), _) if Path::new(IOMMUFD).exists() => (path, IOMMUFD, None),
            (_, Some(number)) => (format!("/dev/vfio/{number}"), CONTAINER, Some(number)),
            (_, None) => return Err(VfioFilesError::NoIommu { address }),
        };
        // The kernel allows only one open file for each group.
        let same_group = others
            .iter()
            .find(|other| group.is_some() && other.group == group);
        let same_interface = others
            .iter()
            .find(|other| other.group.is_some() == group.is_some());
        Ok(Self {
            address,
            device: match same_group {
                Some(other) => Arc::clone(&other.device),
                None => open(&device)?,
            },
            memory: match same_interface {
                Some(other) => Arc::clone(&other.memory),
                None => open(memory)?,
            },
            group,
        })
    }

    /// Returns all file descriptors.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        [self.device.as_fd(), self.memory.as_fd()].into_iter()
    }
}

/// Returns the path of the file for a device, if the kernel has the newer interface.
fn own_file(directory: &Path) -> Option<String> {
    let mut entries = fs::read_dir(directory.join("vfio-dev")).ok()?;
    let name = entries.next()?.ok()?.file_name().into_string().ok()?;
    let path = format!("/dev/vfio/devices/{name}");
    Path::new(&path).exists().then_some(path)
}

/// Returns the file name of the target of a symbolic link.
fn link_target(link: &Path) -> Option<String> {
    let target: PathBuf = fs::read_link(link).ok()?;
    Some(target.file_name()?.to_str()?.to_owned())
}

/// Opens a file for reading and writing.
fn open(address: PciAddress, path: &str) -> Result<Arc<File>, VfioFilesError> {
    let file = OpenOptions::new().read(true).write(true).open(path);
    file.map(Arc::new).map_err(|source| VfioFilesError::Open {
        address,
        path: path.to_owned(),
        source: explained(source),
    })
}

/// Replaces the text of the error for a group that is already open.
fn explained(error: io::Error) -> io::Error {
    if error.kind() == ErrorKind::ResourceBusy {
        let detail = "another process uses the device, or another device of its IOMMU group";
        return io::Error::new(ErrorKind::ResourceBusy, detail);
    }
    error
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use kiln_error_codes::ErrorCode;

    use super::*;

    /// Creates the directory of a device with this driver and group.
    fn device(name: &str, driver: Option<&str>, group: Option<&str>) -> PathBuf {
        let root = std::env::temp_dir().join(format!("kiln-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let directory = root.join("0000:01:00.0");
        fs::create_dir_all(&directory).unwrap();
        for (link, target) in [("driver", driver), ("iommu_group", group)] {
            if let Some(target) = target {
                symlink(format!("../{target}"), directory.join(link)).unwrap();
            }
        }
        root
    }

    #[test]
    fn a_device_that_is_not_ready_is_refused_with_a_fix() {
        let address = "01:00.0".parse().unwrap();
        for (driver, group, code, fix) in [
            (
                Some("r8169"),
                Some("999999"),
                ErrorCode::HostDeviceNotReady,
                "unbind",
            ),
            (
                None,
                Some("999999"),
                ErrorCode::HostDeviceNotReady,
                "driver_override",
            ),
            (
                Some("vfio-pci"),
                None,
                ErrorCode::HostDeviceNotReady,
                "VT-d",
            ),
        ] {
            let root = device("not-ready", driver, group);
            let error = HostDeviceFiles::open_one(address, &root, &[]).unwrap_err();
            assert_eq!(error.code(), code, "{error}");
            assert!(error.fix().unwrap().contains(fix), "{error}");
            fs::remove_dir_all(root).unwrap();
        }
        let other = "02:00.0".parse().unwrap();
        let root = device("absent", None, None);
        let error = HostDeviceFiles::open_one(other, &root, &[]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::HostDeviceNotFound);
        fs::remove_dir_all(root).unwrap();
    }
}
