//! The device file of the driver, which can be passed to another process before it has an owner.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::Mutex;

use rustix::fs::{Dev, FileType, fstat, makedev};
use thiserror::Error;

use crate::driver::Driver;
use crate::requests::{self, RingState};
use crate::{FEATURES_OF_QUEUES, POLLING_TIME_US, RECEIVE, TRANSMIT, VhostNet};

/// The device file of the driver.
pub(crate) const VHOST_NET: &str = "/dev/vhost-net";

/// The major number of the device file, which is that of all `misc` devices.
const MISC_MAJOR: u32 = 10;

/// The minor number of the device file, `VHOST_NET_MINOR`.
const VHOST_NET_MINOR: u32 = 238;

/// The host cannot provide vhost-net.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum VhostError {
    /// The device file cannot be opened.
    #[error("cannot open {VHOST_NET}: {0}")]
    Open(#[source] io::Error),
    /// The passed file is not the device file of the driver.
    #[error("the file descriptor is not that of {VHOST_NET}")]
    NotVhostNet,
    /// The driver refused to start its thread.
    #[error("vhost-net cannot start its thread: {0}")]
    Thread(#[source] io::Error),
    /// The driver lacks features that the device offers.
    #[error("vhost-net lacks the virtio features {missing:#x}")]
    Features {
        /// The missing features.
        missing: u64,
    },
}

/// An open device file without an owner.
///
/// The driver accesses the address space of the process that takes ownership, and keeps this
/// address space allocated until every copy of the file is closed. Before that, a file can be
/// passed to another process, such as the child of a fork.
#[derive(Debug)]
pub struct VhostFile(File);

impl VhostFile {
    /// Opens the device file.
    ///
    /// # Errors
    ///
    /// Fails if the host has no vhost-net, or refuses access to it.
    pub fn open() -> Result<Self, VhostError> {
        let file = OpenOptions::new().read(true).write(true).open(VHOST_NET);
        file.map(Self).map_err(VhostError::Open)
    }

    /// Accepts a file that another process has opened.
    ///
    /// # Errors
    ///
    /// Fails if the file is not the device file of the driver.
    pub fn from_passed(file: OwnedFd) -> Result<Self, VhostError> {
        let status = fstat(&file).map_err(|_| VhostError::NotVhostNet)?;
        if is_vhost_net(FileType::from_raw_mode(status.st_mode), status.st_rdev) {
            Ok(Self(file.into()))
        } else {
            Err(VhostError::NotVhostNet)
        }
    }

    /// Makes this process the owner, and starts the thread of the driver, which inherits the CPU
    /// affinity of the caller.
    ///
    /// # Errors
    ///
    /// Fails if the file has an owner already, if the kernel cannot create the thread, or if the
    /// driver lacks a feature.
    pub fn connect(self) -> Result<VhostNet, VhostError> {
        let Self(file) = self;
        requests::set_owner(&file).map_err(VhostError::Thread)?;
        let offered = requests::features(&file).map_err(VhostError::Thread)?;
        let missing = FEATURES_OF_QUEUES & !offered;
        if missing != 0 {
            return Err(VhostError::Features { missing });
        }
        for index in [RECEIVE, TRANSMIT] {
            let number = POLLING_TIME_US;
            requests::set_polling_time(&file, RingState { index, number })
                .map_err(VhostError::Thread)?;
        }
        Ok(VhostNet {
            driver: Driver::Kernel(file),
            memory: Mutex::default(),
        })
    }
}

impl AsFd for VhostFile {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Returns whether a file with this type and device number is the device file of the driver.
fn is_vhost_net(kind: FileType, device: Dev) -> bool {
    kind == FileType::CharacterDevice && device == makedev(MISC_MAJOR, VHOST_NET_MINOR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_device_file_of_the_driver_is_accepted() {
        let device = makedev(MISC_MAJOR, VHOST_NET_MINOR);
        assert!(is_vhost_net(FileType::CharacterDevice, device));
        assert!(!is_vhost_net(FileType::BlockDevice, device));
        // `/dev/vhost-vsock` accepts the same requests for an owner.
        assert!(!is_vhost_net(FileType::CharacterDevice, makedev(10, 241)));
        for other in ["/dev/null".into(), std::env::current_exe().unwrap()] {
            let file = File::open(&other).unwrap();
            let error = VhostFile::from_passed(file.into()).unwrap_err();
            assert!(matches!(error, VhostError::NotVhostNet), "{other:?}");
        }
    }
}
