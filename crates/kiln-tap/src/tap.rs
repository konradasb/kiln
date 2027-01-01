//! A tap device: a network interface of the host whose frames a process reads and writes.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use std::{io, thread};

use kiln_error_codes::ErrorCode;
use libc::c_uint;
use rustix::io::ioctl_fionbio;
use rustix::net::{AddressFamily, SocketType, socket};
use thiserror::Error;

mod flags;
#[expect(unsafe_code, reason = "a tap device is set up by ioctls")]
mod requests;

pub use flags::{TUN_F_CSUM, TUN_F_TSO_ECN, TUN_F_TSO4, TUN_F_TSO6};
use flags::{TUN_F_USO4, TUN_F_USO6};
use requests::{Attachment, InterfaceQueues, QueueState};

/// The file from which tap devices are opened.
const TUN: &str = "/dev/net/tun";

/// The flags for UDP segmentation offload. The kernel accepts only both or neither.
pub const UDP_SEGMENTATION: c_uint = TUN_F_USO4 | TUN_F_USO6;

/// The flags for all offloads.
const ALL_OFFLOADS: c_uint =
    TUN_F_CSUM | TUN_F_TSO4 | TUN_F_TSO6 | TUN_F_TSO_ECN | UDP_SEGMENTATION;

/// The MTU of Ethernet, in bytes.
const ETHERNET_MTU: u16 = 1500;

/// The time limit for a device in use to become free. It is the same as for disk images, because
/// the kernel closes all files of a killed process one after another. The close of a tap device can
/// also wait for the network configuration of the host and for RCU grace periods. In a test, new
/// processes kept a device in use for up to 8 ms.
const PATIENCE: Duration = Duration::from_millis(500);

/// The time between two attempts to open a device in use.
const INTERVAL: Duration = Duration::from_millis(1);

/// An error of a tap device.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum TapError {
    /// The name is not valid for a tap device.
    #[error("{name:?} is not a name that a tap device can have")]
    InvalidName {
        /// The name.
        name: String,
    },
    /// The device does not exist.
    #[error("there is no tap device {name}")]
    NotFound {
        /// The name of the device.
        name: String,
    },
    /// Another process uses the device, for example another VM.
    #[error("the tap device {name} is in use")]
    InUse {
        /// The name of the device.
        name: String,
    },
    /// The device has only one queue.
    #[error(
        "the tap device {name} has only one queue, because it was not created with `multi_queue`"
    )]
    OneQueue {
        /// The name of the device.
        name: String,
    },
    /// The file `/dev/net/tun` cannot be opened.
    #[error("cannot open {TUN}: {0}")]
    Open(#[source] io::Error),
    /// The kernel refuses to attach to the device.
    #[error("cannot use {name} as a tap device: {source}")]
    Attach {
        /// The name of the device.
        name: String,
        /// The cause.
        source: io::Error,
    },
    /// The kernel refuses to configure the device.
    #[error("cannot set up the tap device {name}: {source}")]
    SetUp {
        /// The name of the device.
        name: String,
        /// The cause.
        source: io::Error,
    },
    /// The passed file does not belong to a tap device.
    #[error("the file descriptor is not that of a tap device: {0}")]
    NotATap(#[source] io::Error),
    /// The passed tap device was opened without the required flags.
    #[error("the tap device must be opened with `IFF_TAP | IFF_NO_PI | IFF_VNET_HDR`")]
    WrongHeaders,
}

impl TapError {
    /// Returns the stable code of the error.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidName { .. } => ErrorCode::InvalidValue,
            Self::NotFound { .. } => ErrorCode::NoTap,
            Self::InUse { .. } => ErrorCode::TapInUse,
            _ => ErrorCode::TapNotAllowed,
        }
    }
}

/// The origin of a tap device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Origin {
    /// The device must exist already.
    Existing,
    /// The device is created.
    New,
}

/// A tap device of the host, in non-blocking mode.
///
/// A device with several queues distributes the frames for the process among them. The frames of a
/// connection stay in one queue. At first, only the first queue takes part. It always does, so that
/// the kernel counts the device as used.
#[derive(Debug)]
pub struct Tap {
    /// The file of the first queue.
    first: File,
    /// The files of the other queues.
    others: Vec<File>,
    /// The number of queues that take part. These are the first ones.
    active_count: Mutex<usize>,
    /// Whether the log contains a warning about a failure of the device.
    has_reported_failure: AtomicBool,
    /// Whether the host supports UDP segmentation offload.
    has_udp_segmentation: bool,
    /// The MTU in bytes.
    mtu: u16,
}

impl Tap {
    /// Opens a tap device in the network namespace of this thread, with this number of queues. More
    /// than one require a device with the flag `multi_queue`.
    ///
    /// If the device is in use, this waits for up to 500 ms, for two reasons:
    ///
    /// - The kernel closes the files of a killed VM process only at the end of its exit.
    /// - If a VM process forks or starts a program while it closes the device, the new process has
    ///   a copy of the open file until it closes the copy or calls `exec`.
    ///
    /// # Errors
    ///
    /// Fails if the device does not exist, or is unusable, for example because another VM uses it.
    pub fn open(name: &str, queue_count: usize) -> Result<Self, TapError> {
        let started = Instant::now();
        loop {
            match Self::attach_to(name, Origin::Existing, queue_count) {
                Err(TapError::InUse { .. }) if started.elapsed() < PATIENCE => {
                    thread::sleep(INTERVAL);
                }
                result => return result,
            }
        }
    }

    /// Creates a tap device in the network namespace of this thread, with this number of queues.
    /// The device exists until its files are closed, and keeps the namespace alive for as long.
    ///
    /// # Errors
    ///
    /// Fails if the name is not valid, if an interface has this name, or if the kernel refuses to
    /// create the device, for example because the process lacks `CAP_NET_ADMIN`.
    pub fn create(name: &str, queue_count: usize) -> Result<Self, TapError> {
        Self::attach_to(name, Origin::New, queue_count)
    }

    /// Opens or creates a tap device.
    fn attach_to(name: &str, origin: Origin, queue_count: usize) -> Result<Self, TapError> {
        let owned = || name.to_owned();
        let bytes = requests::name_bytes(name);
        let bytes = bytes.ok_or_else(|| TapError::InvalidName { name: owned() })?;
        let setting_up = |source| TapError::SetUp {
            name: owned(),
            source,
        };
        let any_socket = socket(AddressFamily::INET, SocketType::DGRAM, None);
        let any_socket = any_socket.map_err(|error| setting_up(error.into()))?;
        let has_several_queues = match origin {
            // A device that is to be created is not looked up, because the kernel would first
            // search for a module of that name, which takes 8 ms.
            Origin::New => Some(queue_count > 1),
            // `TUNSETIFF` creates a missing device, which would then be connected to nothing.
            Origin::Existing if !requests::exists(&any_socket, bytes) => {
                return Err(TapError::NotFound { name: owned() });
            }
            Origin::Existing => match requests::read_queues(&any_socket, bytes) {
                InterfaceQueues::Several { attached: 0 } => Some(true),
                // The kernel would let several processes share the device.
                InterfaceQueues::Several { .. } => {
                    return Err(TapError::InUse { name: owned() });
                }
                InterfaceQueues::Other if queue_count > 1 => {
                    return Err(TapError::OneQueue { name: owned() });
                }
                InterfaceQueues::Other => Some(false),
                // Each attached file gives the device a link, if the device is up.
                InterfaceQueues::Unknown if requests::has_link(&any_socket, bytes) => {
                    return Err(TapError::InUse { name: owned() });
                }
                InterfaceQueues::Unknown => None,
            },
        };
        let (first, has_several_queues) = match has_several_queues {
            Some(several) => (open_queue(name, bytes, origin, several)?, several),
            None => open_by_trial(name, bytes, queue_count)?,
        };
        let others = 1..queue_count;
        let others = others.map(|_| open_queue(name, bytes, Origin::Existing, has_several_queues));
        let others = others.collect::<Result<Vec<_>, _>>()?;
        // Another process may have opened the device at the same time.
        if let InterfaceQueues::Several { attached } = requests::read_queues(&any_socket, bytes)
            && usize::try_from(attached).is_ok_and(|attached| attached > others.len() + 1)
        {
            return Err(TapError::InUse { name: owned() });
        }
        let mtu = requests::read_mtu(&any_socket, bytes).map_err(setting_up)?;
        Self::with_queues(first, others, mtu).map_err(setting_up)
    }

    /// Returns the tap device of files that another process has opened with [`Self::open`], or in
    /// the same way with a virtio header of 12 bytes: one file for each queue. `mtu` is the MTU in
    /// bytes, which only a process in the network namespace of the device can read.
    ///
    /// # Errors
    ///
    /// Fails if there is no file, or if a file does not belong to a tap device.
    pub fn from_files(files: Vec<OwnedFd>, mtu: u16) -> io::Result<Self> {
        for file in &files {
            // A blocking read would also stop the other devices of the worker.
            ioctl_fionbio(file, true)?;
        }
        let mut files = files.into_iter().map(File::from);
        let first = files.next().ok_or(io::ErrorKind::InvalidInput)?;
        Self::with_queues(first, files.collect(), mtu)
    }

    /// Returns the tap device of a file that another program has opened with the flags `IFF_TAP`,
    /// `IFF_NO_PI` and `IFF_VNET_HDR`. A macvtap device works too.
    ///
    /// The MTU is read from the device if this thread is in the same network namespace. Otherwise,
    /// the MTU of Ethernet is assumed, because the kernel does not report the real one. The
    /// namespace counts as the same if it contains an interface with the name and the MAC address
    /// of the device.
    ///
    /// # Errors
    ///
    /// Fails if the file does not belong to such a device. A missing `IFF_NO_PI` is not detected
    /// for a tap device: the kernel reports the same bit (`IFF_NOFILTER`) if it has no filter.
    pub fn from_passed(file: OwnedFd) -> Result<Self, TapError> {
        let file = File::from(file);
        let (name, has_headers) = requests::read_device(&file).map_err(TapError::NotATap)?;
        if !has_headers {
            return Err(TapError::WrongHeaders);
        }
        requests::set_header_size(&file).map_err(TapError::NotATap)?;
        let mtu = read_mtu_of_passed(&file, name).unwrap_or_else(|error| {
            log::warn!(
                "the MTU of a tap device is unknown, and assumed to be {ETHERNET_MTU}: {error}"
            );
            ETHERNET_MTU
        });
        Self::from_files(vec![file.into()], mtu).map_err(TapError::NotATap)
    }

    /// Returns the device with these queues, of which only the first one takes part. Detects
    /// whether the host supports UDP segmentation offload, and disables all offloads until a driver
    /// accepts some.
    fn with_queues(first: File, others: Vec<File>, mtu: u16) -> io::Result<Self> {
        for queue in &others {
            match requests::set_queue(queue, QueueState::Detached) {
                // The process that opened the device has already detached this queue.
                Err(error) if error.kind() == io::ErrorKind::InvalidInput => {}
                result => result?,
            }
        }
        let mut tap = Self {
            first,
            others,
            active_count: Mutex::new(1),
            has_reported_failure: AtomicBool::new(false),
            has_udp_segmentation: false,
            mtu,
        };
        // Linux before 6.2 rejects the flags for UDP segmentation offload.
        tap.has_udp_segmentation = tap.set_offloads(ALL_OFFLOADS).is_ok();
        tap.set_offloads(0)?;
        Ok(tap)
    }

    /// Returns the number of queues.
    #[must_use]
    pub fn queue_count(&self) -> usize {
        self.others.len() + 1
    }

    /// Returns the file of the queue with this index, or of the first one if the device has fewer
    /// queues.
    #[must_use]
    pub fn queue(&self, index: usize) -> BorrowedFd<'_> {
        self.files()
            .nth(index)
            .unwrap_or_else(|| self.first.as_fd())
    }

    /// Returns the files of all queues.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        [&self.first]
            .into_iter()
            .chain(&self.others)
            .map(AsFd::as_fd)
    }

    /// Returns the file of the first queue, and those of the others. Another process can receive
    /// the files and continue to use the device.
    #[must_use]
    pub fn into_files(self) -> (OwnedFd, Vec<OwnedFd>) {
        let others = self.others.into_iter().map(OwnedFd::from);
        (self.first.into(), others.collect())
    }

    /// Selects the number of queues that take part, starting with the first. The host sends no
    /// frames to the others. The first queue always takes part.
    ///
    /// # Errors
    ///
    /// Fails if the device has fewer queues, or if the kernel refuses the change. Some of the
    /// queues can then have changed.
    pub fn activate_queues(&self, count: usize) -> io::Result<()> {
        if count == 0 || count > self.queue_count() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let active = self.active_count.lock();
        let mut active = active.unwrap_or_else(PoisonError::into_inner);
        // The kernel numbers the queues in the order in which they are attached, and moves the last
        // one to the place of a detached one. With this order, no number changes.
        for (index, queue) in self.files().enumerate().take(count).skip(*active) {
            unless_socket(requests::set_queue(queue, QueueState::Attached))?;
            *active = index + 1;
        }
        for index in (count..*active).rev() {
            unless_socket(requests::set_queue(self.queue(index), QueueState::Detached))?;
            *active = index;
        }
        Ok(())
    }

    /// Logs a warning if the error of a read or write shows that the host has removed or disabled
    /// the device. Further errors cause no warning, because each frame of the guest can lead to
    /// one.
    pub fn report_failure(&self, error: &io::Error) {
        if let Some(cause) = self.first_failure(error) {
            log::warn!("the guest has lost a network: the tap device {cause}");
        }
    }

    /// Returns the cause for the warning, if none was logged yet.
    fn first_failure(&self, error: &io::Error) -> Option<&'static str> {
        let cause = failure(error)?;
        let is_first = !self.has_reported_failure.swap(true, Ordering::Relaxed);
        is_first.then_some(cause)
    }

    /// Returns a tap device that uses datagram sockets instead, one for each queue. Each datagram
    /// is a frame with its virtio header. The sockets must be in non-blocking mode. A socket
    /// receives frames even if its queue does not take part.
    #[cfg(feature = "socket")]
    #[must_use]
    pub fn from_sockets(
        first: std::os::unix::net::UnixDatagram,
        others: Vec<std::os::unix::net::UnixDatagram>,
    ) -> Self {
        let file = |socket| File::from(OwnedFd::from(socket));
        Self {
            first: file(first),
            others: others.into_iter().map(file).collect(),
            active_count: Mutex::new(1),
            has_reported_failure: AtomicBool::new(false),
            has_udp_segmentation: true,
            mtu: 1500,
        }
    }

    /// Returns the MTU in bytes. The value does not follow later changes to the device.
    #[must_use]
    pub fn mtu(&self) -> u16 {
        self.mtu
    }

    /// Returns whether the host supports UDP segmentation offload.
    #[must_use]
    pub fn has_udp_segmentation(&self) -> bool {
        self.has_udp_segmentation
    }

    /// Sets the offloads (`TUN_F_*`) that the guest accepts for frames from the host.
    ///
    /// # Errors
    ///
    /// Fails if the kernel does not support this combination.
    pub fn set_offloads(&self, flags: c_uint) -> io::Result<()> {
        // The setting is that of the device, for all queues.
        unless_socket(requests::set_offloads(&self.first, flags))
    }
}

/// Returns the MTU of a device that another program has opened, if it is in the network namespace
/// of this thread. `name` is its name.
///
/// The kernel reports an MTU only for a name, which another interface can have in this namespace.
/// It reports the namespace of a device only to a process with `CAP_NET_ADMIN`, so the MAC
/// addresses are compared instead.
fn read_mtu_of_passed(file: &File, name: [u8; requests::NAME_SIZE]) -> io::Result<u16> {
    let any_socket = socket(AddressFamily::INET, SocketType::DGRAM, None)?;
    let found = requests::read_mac_address(&any_socket, name)?;
    if found != requests::read_mac_address(file, name)? {
        return Err(io::Error::other(
            "the device is in another network namespace",
        ));
    }
    requests::read_mtu(&any_socket, name)
}

/// Returns what has happened to a device, if a read or write failed with this error because of it.
fn failure(error: &io::Error) -> Option<&'static str> {
    match error.raw_os_error()? {
        #[cfg(target_os = "linux")]
        libc::EBADFD => Some("was removed from the host"),
        libc::EIO => Some("is down on the host"),
        _ => None,
    }
}

/// Returns the result of a request to a tap device. With the feature `socket`, the file can be a
/// socket, for which every request succeeds without an effect.
fn unless_socket(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if cfg!(feature = "socket") && error.raw_os_error() == Some(libc::ENOTTY) => {
            Ok(())
        }
        result => result,
    }
}

/// Returns a new file that is attached to a device as a queue. `bytes` is the name in the form that
/// the kernel expects.
fn open_queue(
    name: &str,
    bytes: [u8; requests::NAME_SIZE],
    origin: Origin,
    has_several_queues: bool,
) -> Result<File, TapError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(TUN)
        .map_err(TapError::Open)?;
    let attachment = Attachment {
        is_new: origin == Origin::New,
        has_several_queues,
    };
    let name = || name.to_owned();
    requests::attach(&file, bytes, attachment).map_err(|source| match source.kind() {
        io::ErrorKind::ResourceBusy => TapError::InUse { name: name() },
        _ => TapError::Attach {
            name: name(),
            source,
        },
    })?;
    requests::set_header_size(&file).map_err(|source| TapError::SetUp {
        name: name(),
        source,
    })?;
    Ok(file)
}

/// Returns a new file that is attached to an existing device as its first queue, and whether the
/// device has the flag `multi_queue`. This is for kernels that do not report the flag. They refuse
/// a request whose flag differs from that of the device.
fn open_by_trial(
    name: &str,
    bytes: [u8; requests::NAME_SIZE],
    queue_count: usize,
) -> Result<(File, bool), TapError> {
    match open_queue(name, bytes, Origin::Existing, true) {
        Err(TapError::Attach { source, .. }) if source.kind() == io::ErrorKind::InvalidInput => {
            if queue_count > 1 {
                return Err(TapError::OneQueue {
                    name: name.to_owned(),
                });
            }
            Ok((open_queue(name, bytes, Origin::Existing, false)?, false))
        }
        result => Ok((result?, true)),
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
