//! The inputs of a machine besides its spec, including resources that are created in advance.
//!
//! Every machine needs an empty VM and several threads, independently of its spec. A process that
//! waits for a request creates them in advance, so the guest starts a few milliseconds earlier.
//!
//! The VM has the largest effect. Linux sends a uevent for each new VM, which causes about 3 ms of
//! work for udev. This work often runs on the CPU on which the creator has just gone to sleep, and
//! the creator sleeps shortly afterwards, when it adds memory. A process without a wait for a
//! request therefore also creates the VM first.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::JoinHandle;

use kiln_event_loop::StartingWorker;
use kiln_host_network::HostNetwork;
use kiln_hypervisor::Hypervisor;
use kiln_memory::GuestMemory;
use kiln_spec::VmSpec;
use kiln_thread::{IdleThread, thread};
use kiln_vsock::UnboundSocket;

use super::MachineError;
use super::architecture::{HostProcessor, ProcessorDescription, check_counter, check_described};
use super::connected_console::console_worker;
use super::empty_vm::EmptyVm;
use super::forking::start_helper;
use super::host_hypervisor::open_hypervisor;
use super::passed_files::PassedFiles;
use super::workers::first_worker;
use crate::console::ConsoleFiles;
use crate::events::{EventSender, MachineEvents, machine_events};
use crate::open_files::prepare_open_files;
use crate::vcpus::PreparedVcpuThread;

/// The inputs of a machine besides its spec.
#[derive(Debug, Default)]
pub struct Provisions {
    /// The console files for a terminal, if the spec requires one.
    pub terminal: Option<ConsoleFiles>,
    /// The resources that were created in advance, if any.
    pub groundwork: Option<Groundwork>,
    /// The passed file descriptors that the spec refers to.
    pub files: PassedFiles,
    /// The networks of cards with the backend `automatic`, by the ID of the card. Kiln creates
    /// those that are missing, for which it needs privileges.
    pub networks: BTreeMap<String, HostNetwork>,
}

impl From<Option<ConsoleFiles>> for Provisions {
    fn from(terminal: Option<ConsoleFiles>) -> Self {
        Self {
            terminal,
            ..Self::default()
        }
    }
}

/// The resources of every machine, independently of its spec. Missing ones are created on demand.
#[derive(Debug)]
pub struct Groundwork {
    /// The hypervisor of the host.
    pub(super) hypervisor: Arc<dyn Hypervisor>,
    /// An empty VM. Only the process that created it can use it.
    vm: Option<AdvanceVm>,
    /// The description of the host CPU.
    host_processor: Option<HostProcessor>,
    /// The loader thread, for a boot.
    pub(super) loader_thread: Option<IdleThread>,
    /// The thread of the first vCPU, for a boot.
    pub(super) vcpu_thread: Option<PreparedVcpuThread>,
    /// The channel for machine events.
    events: Option<(EventSender, MachineEvents)>,
    /// A socket for a vsock device.
    pub(super) vsock_socket: Option<UnboundSocket>,
    /// The console thread.
    pub(super) console_worker: Option<StartingWorker>,
    /// The first worker thread for devices.
    pub(super) device_worker: Option<StartingWorker>,
}

/// An empty VM that is created in advance.
#[derive(Debug)]
enum AdvanceVm {
    /// The VM exists.
    Ready(EmptyVm),
    /// A thread creates the VM.
    Underway(JoinHandle<Result<EmptyVm, MachineError>>),
}

impl AdvanceVm {
    /// Returns the VM. Waits for the thread if necessary.
    fn wait(self) -> Result<EmptyVm, MachineError> {
        match self {
            Self::Ready(vm) => Ok(vm),
            Self::Underway(thread) => thread
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        }
    }
}

/// Whether a request waits for the preparation of resources.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Urgency {
    /// The process is idle, and also prepares what a request would not wait for.
    Idle,
    /// A request waits.
    RequestWaits,
}

/// Maps the code of this program, most of which runs for the first time in a request. Linux would
/// otherwise map 64 KiB at each of about twenty page faults. The code is unmapped again after the
/// start of a VM.
fn map_program() {
    if let Err(error) = kiln_program_memory::map_ahead() {
        log::debug!("cannot map the program code in advance: {error}");
    }
}

impl Groundwork {
    /// Creates the resources that both a boot and a restore need first: the VM with its first vCPU.
    /// A thread creates them, so that this process can already open the files of a request. The
    /// process should have no other thread.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor is missing, inaccessible or too old, or if the host cannot create a
    /// thread. The first use of the VM reports other errors.
    pub fn ahead() -> Result<Self, MachineError> {
        prepare_open_files();
        start_helper();
        let hypervisor = open_hypervisor()?;
        let creation = thread("vm").spawn({
            let hypervisor = Arc::clone(&hypervisor);
            move || EmptyVm::new(&*hypervisor)?.with_parts()
        });
        let creation = creation.map_err(MachineError::exhausted("to start a thread"))?;
        Ok(Self {
            vm: Some(AdvanceVm::Underway(creation)),
            ..Self::for_child(hypervisor)
        })
    }

    /// Returns the resources for a guest whose state arrives later. Missing ones are created. The
    /// VM already has the RAM of the guest, and can be used for no other guest. `counter_hz` is the
    /// frequency of the guest's counters, if it is known.
    ///
    /// # Errors
    ///
    /// Fails if the processor of the host lacks a feature that the guest knows or cannot provide
    /// the frequency, if the host cannot create the VM, or if it refuses the memory.
    pub(crate) fn for_arriving_guest(
        groundwork: Option<Self>,
        processor: &ProcessorDescription,
        counter_hz: Option<u64>,
        memory: &GuestMemory,
    ) -> Result<Self, MachineError> {
        let mut groundwork = groundwork.map_or_else(Self::ahead, Ok)?;
        groundwork.drop_boot_threads();
        let host_processor = groundwork.take_host_processor()?;
        check_described(processor, &host_processor, &*groundwork.hypervisor)?;
        groundwork.host_processor = Some(host_processor);
        let mut vm = groundwork.take_vm()?;
        if let Some(counter_hz) = counter_hz {
            check_counter(vm.first_vcpu()?, counter_hz)?;
        }
        vm.add_memory(memory)?;
        groundwork.vm = Some(AdvanceVm::Ready(vm));
        Ok(groundwork)
    }

    /// Returns whether [`Self::complete`] has added the other resources.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.host_processor.is_some()
    }

    /// Adds the other resources, which mainly a boot needs: the threads, the description of the
    /// host CPU, file descriptors for which a client would otherwise wait, and in an idle process
    /// the pages of the PCI bus.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create a thread, or refuses to describe the CPU.
    pub fn complete(&mut self, urgency: Urgency) -> Result<(), MachineError> {
        if self.is_complete() {
            return Ok(());
        }
        self.vcpu_thread = Some(PreparedVcpuThread::new()?);
        let loader_thread = IdleThread::start("loader", move || {
            if urgency == Urgency::Idle {
                map_program();
            }
        });
        self.loader_thread =
            Some(loader_thread.map_err(MachineError::exhausted("to start a thread"))?);
        self.console_worker = Some(console_worker()?);
        self.device_worker = Some(first_worker()?);
        self.events = Some(new_events()?);
        let socket = UnboundSocket::new();
        self.vsock_socket = Some(socket.map_err(MachineError::exhausted("to create a socket"))?);
        // Each page is a memory slot, for which KVM waits. A restore does not need them.
        if urgency == Urgency::Idle
            && let Some(vm) = self.vm.take()
        {
            let vm = vm.wait()?;
            vm.prepare_slots();
            self.vm = Some(AdvanceVm::Ready(vm));
        }
        self.host_processor = Some(HostProcessor::read(&*self.hypervisor)?);
        Ok(())
    }

    /// Creates only the VM, for immediate use with this spec.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor is missing, inaccessible or too old.
    pub(super) fn at_once(spec: &VmSpec) -> Result<Self, MachineError> {
        if spec.lifecycle.forkable {
            start_helper();
        }
        let hypervisor = open_hypervisor()?;
        let vm = Some(AdvanceVm::Ready(EmptyVm::new(&*hypervisor)?));
        Ok(Self {
            vm,
            ..Self::for_child(hypervisor)
        })
    }

    /// Returns the resources for a future child process, which are limited to the hypervisor.
    pub(super) fn for_child(hypervisor: Arc<dyn Hypervisor>) -> Self {
        Self {
            hypervisor,
            vm: None,
            host_processor: None,
            loader_thread: None,
            vcpu_thread: None,
            events: None,
            vsock_socket: None,
            console_worker: None,
            device_worker: None,
        }
    }

    /// Returns the empty VM. Creates it if it does not exist yet.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to create the VM.
    pub(super) fn take_vm(&mut self) -> Result<EmptyVm, MachineError> {
        match self.vm.take() {
            Some(vm) => vm.wait(),
            None => EmptyVm::new(&*self.hypervisor),
        }
    }

    /// Returns the channel for machine events. Creates it if it does not exist yet.
    ///
    /// # Errors
    ///
    /// Fails if this process has reached its limit of open files.
    pub(super) fn take_events(&mut self) -> Result<(EventSender, MachineEvents), MachineError> {
        self.events.take().map_or_else(new_events, Ok)
    }

    /// Ends the prepared threads for a boot. A restore starts its own threads, because the guest
    /// answered 1 ms later with the prepared ones (decision 0095).
    pub(super) fn drop_boot_threads(&mut self) {
        self.loader_thread = None;
        self.vcpu_thread = None;
    }

    /// Returns the description of the host CPU, which remains available. Reads it if necessary.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to describe the CPU.
    #[cfg_attr(
        target_arch = "aarch64",
        expect(dead_code, reason = "KVM limits the addresses of a guest itself")
    )]
    pub(super) fn host_processor(&mut self) -> Result<&HostProcessor, MachineError> {
        let processor = self.take_host_processor()?;
        Ok(self.host_processor.insert(processor))
    }

    /// Returns the description of the host CPU. Reads it if necessary.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses to describe the CPU.
    pub(super) fn take_host_processor(&mut self) -> Result<HostProcessor, MachineError> {
        match self.host_processor.take() {
            Some(processor) => Ok(processor),
            None => Ok(HostProcessor::read(&*self.hypervisor)?),
        }
    }
}

/// Returns a new channel for machine events.
fn new_events() -> Result<(EventSender, MachineEvents), MachineError> {
    machine_events().map_err(MachineError::exhausted(
        "to create an event file descriptor",
    ))
}
