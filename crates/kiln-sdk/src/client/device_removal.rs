//! Requests to remove devices from a running VM.

use std::thread;
use std::time::{Duration, Instant};

use kiln_api::{Vm, VmState};
use kiln_spec::VmSpec;

use super::Client;
use super::devices::{device_path, ids, tags};
use crate::Error;

/// The interval between two checks whether the guest has released a device.
const INTERVAL: Duration = Duration::from_millis(5);

/// The minimum time limit of a check, so that a process can also answer the last one.
const MIN_TIMEOUT: Duration = Duration::from_millis(200);

impl Client {
    /// Requests the guest to release a disk, and returns the VM. The guest may take its time:
    /// [`wait_for_removal`](Self::wait_for_removal) waits for it. A repeated request notifies the
    /// guest again.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such disk.
    pub fn remove_disk(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "disks", id), &[])
    }

    /// Requests the guest to release a network card, like [`remove_disk`](Self::remove_disk).
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such card.
    pub fn remove_network(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "networks", id), &[])
    }

    /// Requests the guest to release a shared directory, like [`remove_disk`](Self::remove_disk).
    /// The guest should unmount the directory first. The files on the host remain.
    /// [`wait_for_share_removal`](Self::wait_for_share_removal) waits for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no share with this
    /// tag.
    pub fn remove_share(&self, name: &str, tag: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "shares", tag), &[])
    }

    /// Requests the guest to release a vhost-user device, like [`remove_disk`](Self::remove_disk).
    /// Kiln closes the connection to the back end after the removal.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_vhost_user(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "vhost-user", id), &[])
    }

    /// Requests the guest to release a pmem device, like [`remove_disk`](Self::remove_disk). The
    /// guest should unmount its file system first. The image on the host remains.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_pmem(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "pmem", id), &[])
    }

    /// Requests the guest to release a PCI device of the host, like
    /// [`remove_disk`](Self::remove_disk). The host can use the device again after the removal.
    ///
    /// # Errors
    ///
    /// Fails if the VM does not exist or does not support hotplug, or if it has no such device.
    pub fn remove_host_device(&self, name: &str, id: &str) -> Result<Vm, Error> {
        self.request("DELETE", &device_path(name, "host-devices", id), &[])
    }

    /// Waits until a VM has no disk, network card, vhost-user device, pmem device or PCI device of
    /// the host with this ID, at most for `timeout`. A stopped VM releases all devices.
    ///
    /// # Errors
    ///
    /// Fails with [`Error::TimedOut`] if the guest does not release the device in time. The request
    /// for the removal stays in effect. Fails with an [`Error::Problem`] if the host could not
    /// write the last writes of the guest to the overlay of a disk. The VM has released the disk
    /// in this case.
    pub fn wait_for_removal(&self, name: &str, id: &str, timeout: Duration) -> Result<(), Error> {
        let mut vm = self.wait_until(name, timeout, |spec| !ids(spec).any(|known| known == id))?;
        let problem = vm.lost_writes.remove(id);
        problem.map_or(Ok(()), |problem| Err(Error::Problem(Box::new(problem))))
    }

    /// Waits until a VM has no shared directory with this tag, like
    /// [`wait_for_removal`](Self::wait_for_removal).
    ///
    /// # Errors
    ///
    /// Fails with [`Error::TimedOut`] if the guest does not release the directory in time. The
    /// request for the removal stays in effect.
    pub fn wait_for_share_removal(
        &self,
        name: &str,
        tag: &str,
        timeout: Duration,
    ) -> Result<(), Error> {
        self.wait_until(name, timeout, |spec| !tags(spec).any(|known| known == tag))
            .map(drop)
    }

    /// Waits until the spec of a VM fulfils a condition or the VM has stopped, at most for
    /// `timeout`. Returns the VM.
    fn wait_until(
        &self,
        name: &str,
        timeout: Duration,
        is_done: impl Fn(&VmSpec) -> bool,
    ) -> Result<Vm, Error> {
        let started = Instant::now();
        loop {
            let rest = timeout.saturating_sub(started.elapsed()).max(MIN_TIMEOUT);
            let limited = Self {
                timeout: Some(self.timeout.map_or(rest, |timeout| timeout.min(rest))),
                ..self.clone()
            };
            let vm = limited.vm(name)?;
            if vm.state == VmState::Stopped || is_done(&vm.spec) {
                return Ok(vm);
            }
            if started.elapsed() >= timeout {
                return Err(Error::TimedOut);
            }
            thread::sleep(INTERVAL);
        }
    }
}
