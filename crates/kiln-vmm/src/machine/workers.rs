//! The worker threads for devices.

use std::collections::VecDeque;
use std::sync::Arc;

use kiln_block::IoMethod;
use kiln_confinement::ThreadKind;
use kiln_event_loop::{StartingWorker, Worker};
use kiln_shared_directory::SharedDirectory;

use super::MachineError;

/// Starts the first worker, without waiting for it.
///
/// # Errors
///
/// Fails if the host cannot create a thread.
pub(super) fn first_worker() -> Result<StartingWorker, MachineError> {
    Worker::start_in_background("worker0").map_err(MachineError::exhausted("to start a thread"))
}

/// Starts a worker with this name.
fn start(name: &str) -> Result<Worker, MachineError> {
    Worker::start(name).map_err(MachineError::exhausted("to start a thread"))
}

/// Assigns the devices, and each queue of a disk, to workers. A worker is started only when a device
/// needs it.
#[derive(Default)]
pub(super) struct Workers {
    /// The first worker, if it was started in advance and has no device yet.
    unused: Option<StartingWorker>,
    /// The workers with devices, starting with the next one to use.
    started: VecDeque<Arc<Worker>>,
    /// The maximum number of workers in the pool.
    limit: usize,
    /// The number of workers that serve only one disk.
    disk_worker_count: usize,
    /// The number of workers that serve only one pmem device.
    pmem_worker_count: usize,
    /// The number of workers that serve only one shared directory.
    share_worker_count: usize,
}

impl Workers {
    /// Returns a pool with at most `limit` workers, but at least one. `first` is a worker that was
    /// started in advance.
    pub(super) fn new(limit: u32, first: Option<StartingWorker>) -> Self {
        Self {
            unused: first,
            started: VecDeque::new(),
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
            disk_worker_count: 0,
            pmem_worker_count: 0,
            share_worker_count: 0,
        }
    }

    /// Returns the worker for the next device or queue.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn next(&mut self) -> Result<Arc<Worker>, MachineError> {
        let count = self.started.len();
        let least_busy = if count < self.limit {
            None
        } else {
            self.started.pop_front()
        };
        let worker = match (least_busy, self.unused.take()) {
            (Some(worker), _) => worker,
            (None, Some(first)) => {
                let first = first.wait();
                Arc::new(first.map_err(MachineError::exhausted("to start a thread"))?)
            }
            (None, None) => Arc::new(start(&format!("worker{count}"))?),
        };
        self.started.push_back(Arc::clone(&worker));
        Ok(worker)
    }

    /// Returns the worker for each queue of a disk with this method.
    ///
    /// A worker that a request can block serves only this disk, so that the other devices never wait
    /// for the storage. These workers do not count towards the limit of the pool, but a disk has at
    /// most `limit` of them, unless every request blocks its worker.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn of_disk(
        &mut self,
        method: IoMethod,
        queue_count: u32,
    ) -> Result<Vec<Arc<Worker>>, MachineError> {
        let queue_count = usize::try_from(queue_count).unwrap_or(usize::MAX);
        let own_count = match method {
            IoMethod::IoUring => return (0..queue_count).map(|_| self.next()).collect(),
            IoMethod::SynchronousWrites => queue_count.min(self.limit),
            IoMethod::Synchronous => queue_count,
        };
        let own = (0..own_count).map(|_| self.start_for_disk());
        let own = own.collect::<Result<Vec<_>, _>>()?;
        Ok(own.iter().cycle().take(queue_count).cloned().collect())
    }

    /// Starts a worker for a writable pmem device. Its flushes block the worker, so it serves only
    /// this device, and does not count towards the limit of the pool.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn of_pmem(&mut self) -> Result<Arc<Worker>, MachineError> {
        let worker = start(&format!("pmem{}", self.pmem_worker_count))?;
        self.pmem_worker_count = self.pmem_worker_count.saturating_add(1);
        Ok(Arc::new(worker))
    }

    /// Returns the worker for the vsock device. If the guest can connect to sockets of the host, the
    /// device has a worker of its own, which does not count towards the limit of the pool. The
    /// workers of the pool cannot connect to sockets.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn of_vsock(&mut self, has_host_ports: bool) -> Result<Arc<Worker>, MachineError> {
        if !has_host_ports {
            return self.next();
        }
        Worker::start_with_host_sockets(ThreadKind::Worker, "vsock")
            .map(Arc::new)
            .map_err(MachineError::exhausted("to start a thread"))
    }

    /// Starts a worker for a shared directory. Transfers of file content block it, so it serves
    /// only this directory, and does not count towards the limit of the pool.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(super) fn of_share(&mut self) -> Result<Arc<Worker>, MachineError> {
        let name = format!("share{}", self.share_worker_count);
        let worker = SharedDirectory::start_worker(&name);
        self.share_worker_count = self.share_worker_count.saturating_add(1);
        worker
            .map(Arc::new)
            .map_err(MachineError::exhausted("to start a thread"))
    }

    /// Starts a worker that serves only one disk.
    fn start_for_disk(&mut self) -> Result<Arc<Worker>, MachineError> {
        let worker = start(&format!("disk{}", self.disk_worker_count))?;
        self.disk_worker_count = self.disk_worker_count.saturating_add(1);
        Ok(Arc::new(worker))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// Returns the number of different workers for a disk with four queues, and the number of
    /// workers that other devices can use too.
    fn worker_counts(method: IoMethod, limit: u32) -> (usize, usize) {
        let mut workers = Workers::new(limit, None);
        let of_disk = workers.of_disk(method, 4).unwrap();
        assert_eq!(of_disk.len(), 4);
        let different: HashSet<_> = of_disk.iter().map(Arc::as_ptr).collect();
        (different.len(), workers.started.len())
    }

    #[test]
    fn a_blocking_disk_has_its_own_workers() {
        assert_eq!(worker_counts(IoMethod::IoUring, 2), (2, 2));
        assert_eq!(worker_counts(IoMethod::SynchronousWrites, 1), (1, 0));
        assert_eq!(worker_counts(IoMethod::SynchronousWrites, 2), (2, 0));
        assert_eq!(worker_counts(IoMethod::SynchronousWrites, 8), (4, 0));
        assert_eq!(worker_counts(IoMethod::Synchronous, 1), (4, 0));
    }
}
