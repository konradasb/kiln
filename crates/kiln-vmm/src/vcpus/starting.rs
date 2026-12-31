//! The start of the vCPU threads, in parallel with the creation of the devices.
//!
//! [`StartingVcpus`] exist before their threads are ready, and [`RestoringVcpus`] before their
//! states are restored. Both become [`PausedVcpus`] with a wait, which returns the errors of the
//! threads.

use std::sync::Arc;

use kiln_confinement::{Confinement, ThreadKind};
use kiln_hypervisor::{Vcpu, VcpuState};
use kiln_thread::IdleThread;

use super::thread::StartingThread;
use super::{EventListener, PausedVcpus, VcpuEvent, VcpuThreadError};
use crate::Devices;

/// The resources of the vCPU threads that are created before the VM.
#[derive(Debug)]
pub(crate) struct PreparedVcpuThread {
    /// The thread of the first vCPU.
    thread: IdleThread,
    /// The confinement of all vCPU threads, unless the VM requires another kind.
    confinement: Confinement,
}

impl PreparedVcpuThread {
    /// Starts the thread, and compiles the seccomp filter.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread, or if this process has reached its limit of open
    /// files.
    pub(crate) fn new() -> Result<Self, VcpuThreadError> {
        let thread = IdleThread::start("vcpu0", || {});
        let thread = thread.map_err(|source| VcpuThreadError::Start {
            vcpu_index: 0,
            source,
        })?;
        let confinement = Confinement::new(ThreadKind::Vcpu)?;
        Ok(Self {
            thread,
            confinement,
        })
    }
}

/// The vCPUs of a VM whose threads may not be ready yet. A drop ends the threads.
#[must_use = "the vCPUs cannot be used before `wait` or `into_paused`"]
pub(crate) struct StartingVcpus {
    /// The threads, by index.
    threads: Vec<StartingThread>,
}

impl StartingVcpus {
    /// Creates the vCPUs without starting their threads. The first vCPU uses the prepared thread,
    /// if there is one. `kind` is the kind of the threads. See [`PausedVcpus::start`].
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub(crate) fn new(
        prepared: Option<PreparedVcpuThread>,
        kind: ThreadKind,
        vcpus: Vec<Box<dyn Vcpu>>,
        devices: &Arc<Devices>,
        listener: impl Fn(VcpuEvent) + Send + Sync + 'static,
    ) -> Result<Self, VcpuThreadError> {
        let listener: EventListener = Arc::new(listener);
        let (mut idle, confinement) = match prepared {
            Some(prepared) if kind == ThreadKind::Vcpu => {
                (Some(prepared.thread), prepared.confinement)
            }
            prepared => {
                let thread = prepared.map(|prepared| prepared.thread);
                (thread, Confinement::new(kind)?)
            }
        };
        let confinement = Arc::new(confinement);
        let threads = vcpus.into_iter().enumerate().map(|(vcpu_index, vcpu)| {
            let (devices, listener) = (Arc::clone(devices), Arc::clone(&listener));
            StartingThread::new(
                idle.take(),
                vcpu_index,
                vcpu,
                devices,
                listener,
                Arc::clone(&confinement),
            )
        });
        Ok(Self {
            threads: threads.collect(),
        })
    }

    /// Starts all threads without waiting for them.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread.
    pub(crate) fn start(mut self) -> Result<Self, VcpuThreadError> {
        self.threads
            .iter_mut()
            .try_for_each(StartingThread::start)?;
        Ok(self)
    }

    /// Waits until all threads are ready.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot confine them.
    pub(crate) fn wait(self) -> Result<PausedVcpus, VcpuThreadError> {
        let threads = self.threads.into_iter();
        let threads = threads.map(StartingThread::wait_until_ready);
        Ok(PausedVcpus {
            threads: threads.collect::<Result<_, _>>()?,
        })
    }

    /// Returns the vCPUs without starting their threads or waiting for them.
    /// [`PausedVcpus::resume`] does both.
    pub(crate) fn into_paused(self) -> PausedVcpus {
        let threads = self.threads.into_iter();
        PausedVcpus {
            threads: threads.map(StartingThread::into_thread).collect(),
        }
    }

    /// Restores the state of each vCPU, by index, as soon as its thread is ready. The vCPUs use the
    /// clock of the VM.
    ///
    /// # Errors
    ///
    /// Fails if a thread has ended.
    pub(crate) fn restore(self, states: Vec<VcpuState>) -> Result<RestoringVcpus, VcpuThreadError> {
        for (thread, state) in self.threads.iter().zip(states) {
            thread.request_restore(state)?;
        }
        Ok(RestoringVcpus(self))
    }
}

/// The vCPUs of a VM during the restore of their states.
#[must_use = "the restore of a state can fail"]
pub(crate) struct RestoringVcpus(StartingVcpus);

impl RestoringVcpus {
    /// Waits until all states are restored.
    ///
    /// # Errors
    ///
    /// Fails if a state cannot be restored, or if the host cannot confine a thread.
    pub(crate) fn wait(self) -> Result<PausedVcpus, VcpuThreadError> {
        let vcpus = self.0.wait()?;
        for thread in &vcpus.threads {
            thread.wait_until_restored()?;
        }
        Ok(vcpus)
    }
}
