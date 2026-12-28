//! The driver, as seen by a queue pair. Tests can replace it with a simulation.

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, RawFd};

use vmm_sys_util::eventfd::EventFd;

use crate::requests::{self, MemoryTable, RingAddresses, RingFile, RingState};
#[cfg(any(test, feature = "simulation"))]
use crate::simulation::SimulatedDriver;
use crate::{NO_FILE, ServedQueue};

/// A connection to the driver.
#[derive(Debug)]
pub(crate) enum Driver {
    /// The driver of the host kernel, over its open device file.
    Kernel(File),
    /// A simulation.
    #[cfg(any(test, feature = "simulation"))]
    Simulated(SimulatedDriver),
}

impl Driver {
    /// Sets the features that the guest accepted.
    pub(crate) fn set_features(&self, features: u64) -> io::Result<()> {
        match self {
            Self::Kernel(file) => requests::set_features(file, features),
            #[cfg(any(test, feature = "simulation"))]
            Self::Simulated(_) => Ok(()),
        }
    }

    /// Sets the memory of the guest. The driver does not access the previous memory after this
    /// call, even if it serves queues.
    pub(crate) fn set_memory(&self, memory: &MemoryTable) -> io::Result<()> {
        match self {
            Self::Kernel(file) => requests::set_memory(file, memory),
            #[cfg(any(test, feature = "simulation"))]
            Self::Simulated(driver) => driver.set_memory(memory),
        }
    }

    /// Describes a queue, which the driver does not serve yet.
    pub(crate) fn describe_queue(
        &self,
        index: u32,
        served: ServedQueue<'_>,
        errors: &EventFd,
    ) -> io::Result<()> {
        let state = served.queue.state();
        let state = state.ok_or(io::ErrorKind::ResourceBusy)?;
        let file = match self {
            Self::Kernel(file) => file,
            #[cfg(any(test, feature = "simulation"))]
            Self::Simulated(driver) => return driver.set_position(index, state.position),
        };
        let number = |value: u16| RingState {
            index,
            number: value.into(),
        };
        requests::set_size(file, number(state.layout.size))?;
        requests::set_position(file, number(state.position))?;
        let parts = state.layout.host_ranges(served.queue.memory());
        let parts = parts.map_err(io::Error::other)?;
        let [descriptors, available, used] = parts.map(|part| part.as_ptr().expose_provenance());
        let addresses = RingAddresses::new(index, descriptors, available, used);
        requests::set_addresses(file, &addresses)?;
        let event = |event: Option<&EventFd>| RingFile {
            index,
            file: event.map_or(NO_FILE, AsRawFd::as_raw_fd),
        };
        requests::set_error_event(file, event(Some(errors)))?;
        requests::set_interrupt(file, event(served.interrupt))?;
        requests::set_notifications(file, event(Some(served.notifications)))
    }

    /// Attaches a queue to a file, which starts its service, or detaches it.
    pub(crate) fn attach(&self, index: u32, file: RawFd) -> io::Result<()> {
        match self {
            Self::Kernel(device) => requests::set_backend(device, RingFile { index, file }),
            #[cfg(any(test, feature = "simulation"))]
            Self::Simulated(driver) => driver.attach(index, file),
        }
    }

    /// Returns the position of the next chain in a queue.
    pub(crate) fn position(&self, index: u32) -> io::Result<u16> {
        match self {
            Self::Kernel(file) => {
                let position = requests::position(file, index)?;
                u16::try_from(position).map_err(io::Error::other)
            }
            #[cfg(any(test, feature = "simulation"))]
            Self::Simulated(driver) => driver.position(index),
        }
    }
}
