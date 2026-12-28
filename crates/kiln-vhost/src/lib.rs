//! Interface to the vhost-net driver of the host kernel.
//!
//! The driver serves a queue pair of a virtio-net device in a kernel thread. Frames then move
//! between guest memory and a tap device without a system call for each frame, and notifications
//! and interrupts pass between KVM and the driver without a thread of Kiln.
//!
//! The driver reads and writes guest memory by itself. Kiln therefore does not learn which pages it
//! has written, and cannot check that memory is present before the driver reads it. A pair can be
//! passed to the driver and taken back at any time, so the caller takes it back when either
//! matters.
#![cfg(target_os = "linux")]
#![deny(unsafe_code)]
#![warn(clippy::arithmetic_side_effects)]

mod driver;
mod requests;
#[cfg(any(test, feature = "simulation"))]
mod simulation;

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::sync::{Mutex, MutexGuard, PoisonError};

use driver::Driver;
use kiln_memory::{AttachedFile, GuestMemory, MemoryError};
use kiln_virtio::{Queue, features};
use requests::{MemoryRegion, MemoryTable, RingState};
use rustix::fs::{Dev, FileType, fstat, makedev};
#[cfg(any(test, feature = "simulation"))]
use simulation::SimulatedDriver;
use thiserror::Error;
use vmm_sys_util::eventfd::EventFd;

/// The device file of the driver.
const VHOST_NET: &str = "/dev/vhost-net";

/// The major number of the device file, which is that of all `misc` devices.
const MISC_MAJOR: u32 = 10;

/// The minor number of the device file, `VHOST_NET_MINOR`.
const VHOST_NET_MINOR: u32 = 238;

/// `VIRTIO_NET_F_MRG_RXBUF`: a received frame can span several descriptor chains.
const MERGEABLE_BUFFERS: u64 = 1 << 15;

/// The features that change how the driver serves the queues. The tap device handles all others.
const FEATURES_OF_QUEUES: u64 = MERGEABLE_BUFFERS
    | features::INDIRECT_DESCRIPTORS
    | features::EVENT_INDEX
    | features::VERSION_1;

/// The descriptor that stands for no file.
const NO_FILE: RawFd = -1;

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

/// The driver does not serve a queue pair.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StartError {
    /// The driver, or the state of the queues, does not permit the service. The driver has not
    /// accessed the queues.
    #[error(transparent)]
    Refused(#[from] io::Error),
    /// The service failed after its start, and the driver has returned the queues. It may already
    /// have returned chains, so another implementation must continue at these positions.
    #[error("{source}")]
    Returned {
        /// The reason why the service failed.
        source: io::Error,
        /// The positions that the driver has reached.
        positions: PairPositions,
    },
    /// The service failed after its start, and the driver did not return the queues. Nothing else
    /// may serve them until [`VhostNet::stop`] or [`VhostNet::release`] succeeds.
    #[error("{source}, and vhost-net does not return the queues: {refusal}")]
    NotReturned {
        /// The reason why the service failed.
        source: io::Error,
        /// The reason why the driver keeps the queues.
        refusal: io::Error,
    },
}

/// The number of the receive queue in the driver.
const RECEIVE: u32 = 0;

/// The number of the transmit queue in the driver.
const TRANSMIT: u32 = 1;

/// The time for which the driver polls both queues and the tap device before it sleeps, in
/// microseconds. The answer to a small request often arrives within this time, and the driver then
/// does not have to wake up. A longer time costs more CPU time and does not reduce the latency
/// further (decision 0216).
const POLLING_TIME_US: u32 = 20;

/// A queue for the driver, with its events.
#[derive(Clone, Copy, Debug)]
pub struct ServedQueue<'a> {
    /// The queue, at rest.
    pub queue: &'a Queue,
    /// Signalled when the guest has added chains.
    pub notifications: &'a EventFd,
    /// Interrupts the guest.
    pub interrupt: Option<&'a EventFd>,
}

/// The positions of a queue pair, at which another implementation of the device can continue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairPositions {
    /// The position of the receive queue.
    pub receive: u16,
    /// The position of the transmit queue.
    pub transmit: u16,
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

/// A queue pair in the driver. The driver has a kernel thread for it, which belongs to this
/// process.
#[derive(Debug)]
pub struct VhostNet {
    /// The driver, with the open device file.
    driver: Driver,
    /// The memory that the driver accesses. It must outlive the file, so it is declared after it:
    /// the kernel thread ends when the file is closed.
    memory: Mutex<Option<ServedMemory>>,
}

/// The memory of the last [`VhostNet::start`] or [`VhostNet::update_memory`]. The driver accesses
/// it by its addresses in this process, so it must stay mapped.
#[derive(Debug)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the files only keep their mappings alive")
)]
struct ServedMemory {
    /// The RAM.
    memory: GuestMemory,
    /// The files that were attached to it.
    files: Vec<AttachedFile>,
}

impl VhostNet {
    /// Opens the driver, and starts its thread, which inherits the CPU affinity of the caller.
    ///
    /// # Errors
    ///
    /// Fails if the host has no vhost-net, or refuses access to it.
    pub fn open() -> Result<Self, VhostError> {
        VhostFile::open()?.connect()
    }

    /// Returns a connection to a simulated driver that refuses all requests, for tests.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    #[cfg(any(test, feature = "simulation"))]
    pub fn refusing() -> io::Result<Self> {
        Ok(Self {
            // This device does not know the requests.
            driver: Driver::Kernel(File::open("/dev/null")?),
            memory: Mutex::default(),
        })
    }

    /// Returns a connection to a simulated driver whose start always fails, for tests. The driver
    /// serves one chain of the receive queue, and then refuses the transmit queue.
    #[cfg(any(test, feature = "simulation"))]
    #[must_use]
    pub fn failing_after_one_chain() -> Self {
        Self {
            driver: Driver::Simulated(SimulatedDriver::default()),
            memory: Mutex::default(),
        }
    }

    /// Starts to serve a queue pair with a queue of a tap device, which must take part in the
    /// distribution of frames. `features` are those that the guest accepted. `errors` is signalled
    /// when the guest violates the virtio protocol.
    ///
    /// # Errors
    ///
    /// Fails if a queue is not at rest, if the guest memory has too many regions, or if the kernel
    /// refuses a request. The driver then does not serve the pair, unless the error is
    /// [`StartError::NotReturned`]. After [`StartError::Returned`], the positions have changed.
    pub fn start(
        &self,
        features: u64,
        receive: ServedQueue<'_>,
        transmit: ServedQueue<'_>,
        tap: BorrowedFd<'_>,
        errors: &EventFd,
    ) -> Result<(), StartError> {
        self.driver.set_features(features & FEATURES_OF_QUEUES)?;
        self.pass_memory(&mut self.memory(), receive.queue.memory().clone())?;
        self.driver.describe_queue(RECEIVE, receive, errors)?;
        self.driver.describe_queue(TRANSMIT, transmit, errors)?;
        self.serve(receive.notifications, transmit.notifications, tap)
    }

    /// Tells the driver which files are attached to the guest memory now. After this call, the
    /// driver does not access a file that was detached before. It can serve the queues in the
    /// meantime. A driver that has never served the guest needs no update.
    ///
    /// # Errors
    ///
    /// Fails if the guest memory has too many regions, or if the kernel refuses the request. The
    /// driver then still uses the previous files, which stay mapped.
    pub fn update_memory(&self) -> io::Result<()> {
        let mut served = self.memory();
        let memory = served.as_ref().map(|served| served.memory.clone());
        memory.map_or(Ok(()), |memory| self.pass_memory(&mut served, memory))
    }

    /// Passes the guest memory with its current files to the driver. `served` stays locked during
    /// the call. A concurrent start would otherwise pass an earlier list of files after this one.
    fn pass_memory(
        &self,
        served: &mut Option<ServedMemory>,
        memory: GuestMemory,
    ) -> io::Result<()> {
        let files = memory.attached_files();
        self.driver.set_memory(&*table_of(&memory, &files)?)?;
        *served = Some(ServedMemory { memory, files });
        Ok(())
    }

    /// Locks the memory that the driver accesses.
    fn memory(&self) -> MutexGuard<'_, Option<ServedMemory>> {
        // Every update is a single assignment, so the value is valid even after a panic.
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Attaches both queues to a queue of a tap device, and notifies the driver.
    fn serve(
        &self,
        receive_notifications: &EventFd,
        transmit_notifications: &EventFd,
        tap: BorrowedFd<'_>,
    ) -> Result<(), StartError> {
        self.driver.attach(RECEIVE, tap.as_raw_fd())?;
        self.driver
            .attach(TRANSMIT, tap.as_raw_fd())
            .map_err(|error| self.error_after(&[RECEIVE], error))?;
        // The queues may contain chains without a pending notification.
        let notified = receive_notifications.write(1);
        notified
            .and_then(|()| transmit_notifications.write(1))
            .map_err(|error| self.error_after(&[RECEIVE, TRANSMIT], error))
    }

    /// Returns the error for a start that failed with `source`, after an attempt to detach the
    /// queues that were already attached.
    fn error_after(&self, attached: &[u32], source: io::Error) -> StartError {
        match self.detach(attached).and_then(|()| self.positions()) {
            Ok(positions) => StartError::Returned { source, positions },
            Err(refusal) => StartError::NotReturned { source, refusal },
        }
    }

    /// Detaches these queues. The driver ignores this for a queue that is not attached.
    fn detach(&self, queues: &[u32]) -> io::Result<()> {
        let outcomes = queues
            .iter()
            .map(|index| self.driver.attach(*index, NO_FILE));
        // Neither queue stays attached because of an error of the other one.
        outcomes.fold(Ok(()), Result::and)
    }

    /// Stops serving the queue pair, whose positions are no longer necessary.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses a request. It may then still serve the pair.
    pub fn release(&self) -> io::Result<()> {
        self.detach(&[RECEIVE, TRANSMIT])
    }

    /// Stops serving the queue pair, and returns its positions. This waits until the kernel thread
    /// has finished its current batch, so that all chains that it took are back in the used ring.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses a request. The positions are then unknown, and the kernel may
    /// still serve the pair.
    pub fn stop(&self) -> io::Result<PairPositions> {
        self.release()?;
        self.positions()
    }

    /// Returns the positions of both queues, which must be detached.
    fn positions(&self) -> io::Result<PairPositions> {
        Ok(PairPositions {
            receive: self.driver.position(RECEIVE)?,
            transmit: self.driver.position(TRANSMIT)?,
        })
    }
}

/// Returns the guest memory in the format of the driver. A program of the guest can send data from
/// an attached file without a copy, so the files are included.
///
/// Fails if there are more regions than a table can contain.
fn table_of(memory: &GuestMemory, files: &[AttachedFile]) -> io::Result<Box<MemoryTable>> {
    let ram = memory.regions().map(Ok);
    let files = files
        .iter()
        .map(|file| Ok((file.range(), file.host_range()?)));
    let regions = ram.chain(files).map(|region| {
        let (range, host) = region.map_err(|error: MemoryError| io::Error::other(error))?;
        Ok(MemoryRegion {
            guest_address: range.start.as_u64(),
            size: range.size.as_u64(),
            host_address: requests::to_u64(host.as_ptr().expose_provenance()),
            padding: 0,
        })
    });
    let regions: Vec<_> = regions.collect::<io::Result<_>>()?;
    MemoryTable::new(regions.into_iter())
}

#[cfg(test)]
mod tests {
    use kiln_memory::{Backing, FileAccess, FileToAttach, RamRange};
    use kiln_units::{ByteSize, GuestAddress};
    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;

    #[test]
    fn only_the_device_file_of_the_driver_is_accepted() {
        let device = makedev(MISC_MAJOR, VHOST_NET_MINOR);
        assert!(is_vhost_net(FileType::CharacterDevice, device));
        assert!(!is_vhost_net(FileType::BlockDevice, device));
        // `/dev/vhost-vsock` accepts the same requests for an owner.
        assert!(!is_vhost_net(FileType::CharacterDevice, makedev(10, 241)));
        for other in ["/dev/null", "/proc/self/exe"] {
            let file = File::open(other).unwrap();
            let error = VhostFile::from_passed(file.into()).unwrap_err();
            assert!(matches!(error, VhostError::NotVhostNet), "{other}");
        }
    }

    #[test]
    fn a_failed_start_reports_its_cause_and_who_has_the_queues() {
        let refusing = VhostNet::refusing().unwrap();
        let events = [(); 2].map(|()| EventFd::new(0).unwrap());
        let tap = File::open("/dev/null").unwrap();
        let serve = |vhost: &VhostNet| {
            let started = vhost.serve(&events[0], &events[1], tap.as_fd());
            started.unwrap_err()
        };
        let error = serve(&refusing);
        assert!(matches!(error, StartError::Refused(_)), "{error}");

        let failing = VhostNet::failing_after_one_chain();
        let expected = PairPositions {
            receive: 1,
            transmit: 0,
        };
        let error = serve(&failing);
        assert!(
            matches!(error, StartError::Returned { positions, .. } if positions == expected),
            "{error}"
        );

        let cause = io::Error::other("the first error");
        let error = refusing.error_after(&[RECEIVE], cause);
        assert!(matches!(error, StartError::NotReturned { .. }), "{error}");
        assert!(error.to_string().starts_with("the first error"), "{error}");
    }

    #[test]
    fn the_driver_learns_of_a_change_of_the_attached_files() {
        const RAM: u64 = 0;
        const FILE: u64 = 5 << 30;
        let ram = RamRange {
            start: GuestAddress::new(RAM),
            size: ByteSize::from_mib(1),
        };
        let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
        let image = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        image.set_len(2 << 20).unwrap();
        let image = FileToAttach {
            file: &image,
            size: ByteSize::from_mib(2),
            access: FileAccess::ReadWrite,
            start: None,
        };
        let vhost = VhostNet::failing_after_one_chain();
        let Driver::Simulated(driver) = &vhost.driver else {
            unreachable!("the driver is a simulation");
        };
        // The guest has not started its driver yet.
        vhost.update_memory().unwrap();
        assert_eq!(driver.regions(), []);

        vhost
            .pass_memory(&mut vhost.memory(), memory.clone())
            .unwrap();
        assert_eq!(driver.regions(), [RAM]);
        let attached = memory.attach_files(&[image]).unwrap();
        vhost.update_memory().unwrap();
        assert_eq!(driver.regions(), [RAM, FILE]);
        memory.detach_file(&attached[0]);
        // The driver still uses the file, so the connection keeps it.
        let kept = |vhost: &VhostNet| vhost.memory().as_ref().unwrap().files.len();
        assert_eq!(kept(&vhost), 1);
        vhost.update_memory().unwrap();
        assert_eq!(driver.regions(), [RAM]);
        assert_eq!(kept(&vhost), 0);
    }
}
