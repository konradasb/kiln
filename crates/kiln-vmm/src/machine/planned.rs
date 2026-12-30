//! A new machine before the creation of its devices and vCPUs.
//!
//! The creation of a machine from a spec has two steps. The first one detects the errors in the
//! spec and in its files. The second one creates the devices and vCPUs, and fails only if the host
//! refuses an operation. A server answers its client between the two steps (decision 0168).

use std::collections::BTreeMap;
use std::fmt;
use std::mem;
use std::net::Ipv4Addr;
use std::sync::Arc;

use kiln_block::Disk;
use kiln_boot::EntryState;
use kiln_memory::GuestMemory;
use kiln_pci::Slot;
use kiln_spec::VmSpec;
use kiln_trace::try_in_span;
use kiln_units::ByteSize;

use super::address_limit::AddressLimit;
use super::architecture::{BoardState, GuestProcessors, guest_address_bits};
use super::assembly::Assembly;
use super::board::Board;
use super::disk_files::warn_about_format;
use super::empty_vm::EmptyVm;
use super::forking::require_helper;
use super::host_files::{DiskOrigin, HostFiles, Servers};
use super::hotplug::EjectedDisks;
use super::large_bar_window::LargeBarWindow;
use super::loader::{BootFiles, LateFiles, Loader};
use super::memory_layout::MemoryLayout;
use super::parts::Parts;
use super::pmem_files::attach_images;
use super::provisions::{Groundwork, Provisions};
use super::restored_memory::NOT_RESTORED;
use super::vcpu_threads::new_vcpu_threads;
use super::virtio_devices::generate_mac_addresses;
use super::working_set::EarlyUse;
use super::{MachineError, PausedMachine, host_support, shares};
use crate::events::{EventSender, MachineEvents};
use crate::open_files::prepare_open_files;

/// The maximum number of virtio devices that a VM has only once: the vsock device, the entropy
/// source, the balloon and the device for memory hotplug.
const SINGLE_DEVICES: usize = 4;

/// A new machine without devices and vCPUs. All its files are open. The caller keeps the spec, so
/// that a client does not have to wait for a copy.
pub(crate) struct PlannedMachine {
    /// The addresses at which the host reaches the guest, by the ID of the network card.
    addresses: BTreeMap<String, Ipv4Addr>,
    /// The guest memory.
    memory: GuestMemory,
    /// The open files.
    files: HostFiles,
    /// The loader of the boot files.
    loader: Loader,
    /// The initial state of the first vCPU, if the boot files have been checked.
    entry: Option<EntryState>,
    /// The addresses for large BARs, if the machine can have PCI devices of the host.
    large_bars: Option<LargeBarWindow>,
    /// The VM without the devices of the spec.
    empty: EmptyVm,
    /// The receiver of machine events.
    events: MachineEvents,
    /// The sender of machine events.
    sender: EventSender,
}

impl PlannedMachine {
    /// Opens all files of a machine, and starts to check its boot files. The devices in the spec
    /// must have IDs ([`VmSpec::name_devices`]). This method adds the other generated values.
    ///
    /// # Errors
    ///
    /// Fails if the spec is invalid, or if the host cannot provide the required resources.
    pub(super) fn new(
        spec: &mut VmSpec,
        provisions: impl Into<Provisions>,
    ) -> Result<Self, MachineError> {
        spec.validate()?;
        host_support::check_spec(spec)?;
        let Provisions {
            terminal,
            groundwork,
            files: passed,
            networks,
        } = provisions.into();
        let mut groundwork = if let Some(groundwork) = groundwork {
            groundwork
        } else {
            prepare_open_files();
            Groundwork::at_once(spec)?
        };
        require_helper(spec)?;
        let (sender, events) = groundwork.take_events()?;
        // This forks the process, which must happen before the allocation of the guest memory.
        let servers = Servers::start(spec, &passed)?;
        let memory = MemoryLayout::of_spec(spec)?.allocate_without_advice()?;
        // Only a loader thread from the groundwork leaves the memory alone until the assembly.
        if groundwork.loader_thread.is_none() {
            memory.advise()?;
        }
        let address_limit = AddressLimit::of_guest(spec, &memory, &mut groundwork)?;
        address_limit.check(&memory)?;
        let empty = groundwork.take_vm()?;
        let large_bars = if LargeBarWindow::is_needed_by(spec) {
            let address_bits = guest_address_bits(&spec.cpu, &mut groundwork)?;
            LargeBarWindow::of_guest(spec, &memory, address_bits)
        } else {
            None
        };
        let loader = Loader::start(
            BootFiles::open(spec, &passed, large_bars, &*groundwork.hypervisor)?,
            memory.clone(),
            Arc::clone(&empty.vm),
            sender.clone(),
            groundwork.loader_thread.take(),
        )?;
        let disks = DiskOrigin::New;
        let mut files = HostFiles::open(
            spec, groundwork, terminal, &disks, servers, &passed, networks,
        )?;
        files.start_workers()?;
        shares::restore_files(spec, &files.devices.shares, &[])?;
        attach_images(&spec.pmem, &files.devices.pmem, &[], &memory)?;
        address_limit.check(&memory)?;
        if let Some(window) = large_bars {
            window.check_attached_files(&memory)?;
        }
        generate_mac_addresses(spec)?;
        Ok(Self {
            addresses: files.devices.addresses(spec),
            memory,
            files,
            loader,
            entry: None,
            large_bars,
            empty,
            events,
            sender,
        })
    }

    /// Waits until the boot files have been checked.
    ///
    /// # Errors
    ///
    /// Fails if the kernel file is invalid, or if the guest memory is too small.
    pub(crate) fn check_boot_files(&mut self) -> Result<(), MachineError> {
        self.entry = Some(self.loader.check_kernel(&self.memory)?);
        Ok(())
    }

    /// Returns whether [`Self::assemble`] can detect an error in the spec. Only the vCPUs, the PCI
    /// devices of the host and the connections to vhost-user back ends show whether the host
    /// supports some features, and many devices may need more PCI slots than there are.
    pub(crate) fn has_unchecked_features(spec: &VmSpec) -> bool {
        let listed = [
            spec.disks.len(),
            spec.networks.len(),
            spec.shares.len(),
            spec.vhost_user.len(),
            spec.pmem.len(),
            spec.host_devices.len(),
        ];
        let devices = listed.into_iter().sum::<usize>();
        spec.cpu.profile.is_some()
            || spec.cpu.nested_virtualization
            || spec.cpu.hyper_v
            || spec.cpu.performance_counters
            || !spec.vhost_user.is_empty()
            || !spec.host_devices.is_empty()
            || devices.saturating_add(SINGLE_DEVICES) > Slot::all().count()
    }

    /// Creates the devices and the vCPUs. `spec` is the one from [`Self::new`].
    ///
    /// # Errors
    ///
    /// Fails if the host refuses an operation, or for the errors that
    /// [`Self::has_unchecked_features`] describes.
    pub(crate) fn assemble(self, mut spec: VmSpec) -> Result<PausedMachine, MachineError> {
        let Self {
            addresses: _,
            memory,
            mut files,
            loader,
            entry,
            large_bars,
            empty,
            events,
            sender,
        } = self;
        if loader.leaves_check_to_caller() {
            memory.advise()?;
        }
        // If the loader thread checks the kernel, the devices are created meanwhile.
        let entry = match entry {
            None if loader.leaves_check_to_caller() => Some(loader.check_kernel(&memory)?),
            entry => entry,
        };
        let new = BoardState::of_new(&spec, large_bars);
        memory.signal_losses_to(sender.signal());
        empty.vm.add_attached_files(&memory.attached_files())?;
        files.devices.disks.iter().for_each(warn_about_format);
        let hypervisor = Arc::clone(&files.groundwork.hypervisor);
        let panic_target = files.panic_target.take().map(Arc::new);
        let host = files.groundwork.take_host_processor()?;
        let vcpu_thread = files.groundwork.vcpu_thread.take();
        let board = Board::new(empty, memory, &sender, &new)?;
        let host_devices = mem::take(&mut files.devices.host_devices);
        let mut assembly = Assembly::new(&mut spec, board, files, &sender, &new)?;
        for device in assembly.devices {
            assembly.board.add_virtio(device.device)?;
        }
        for device in host_devices {
            assembly.board.add_host_device(device)?;
        }
        // KVM often waits here for about 2 ms after the creation of a VM (decision 0150).
        assembly.board.complete_vm()?;
        assembly.board.prepare_enumeration();
        // On aarch64, the interrupt controller starts after the creation of the vCPUs.
        let (vcpus, processors) = try_in_span("vcpus.create", || {
            GuestProcessors::create(host, &mut assembly.board, &spec.cpu)
        })?;
        assembly.board.connect_interrupts()?;
        // The guest boots on the first vCPU, and starts the others itself.
        let entry = entry.map_or_else(|| loader.wait(), Ok)?;
        let first = vcpus.first().ok_or(MachineError::WrongState {
            problem: "there is no vCPU",
        })?;
        entry.apply(&**first)?;
        let vcpus = new_vcpu_threads(&spec, vcpu_thread, vcpus, &assembly.board, sender.clone())?
            .into_paused();
        let parts = Parts {
            spec,
            address_limit: AddressLimit::of_processors(&processors, &*hypervisor),
            processors,
            stopped_clocks: None,
            paused_at: None,
            events,
            sender,
            board: assembly.board,
            io_devices: assembly.io_devices,
            memory_devices: assembly.memory_devices,
            hypervisor,
            loader,
            workers: assembly.workers,
            host_rules: assembly.host_rules,
            addresses: assembly.addresses,
            console: assembly.console,
            late_files: LateFiles::default(),
            panic_target,
            changes: None,
            earlier_disk_changes: Vec::new(),
            pager: None,
            read_ahead: None,
            ejected_disks: EjectedDisks::default(),
            early_use: EarlyUse::Unknown(NOT_RESTORED),
            held_vcpus: Vec::new(),
        };
        Ok(PausedMachine { vcpus, parts })
    }

    /// Returns the addresses at which the host reaches the guest, by the ID of the network card.
    pub(crate) fn addresses(&self) -> &BTreeMap<String, Ipv4Addr> {
        &self.addresses
    }

    /// Returns the receiver of machine events.
    pub(crate) fn events(&self) -> &MachineEvents {
        &self.events
    }

    /// Returns the guest memory.
    pub(crate) fn memory(&self) -> &GuestMemory {
        &self.memory
    }

    /// Returns the sizes of the disks, in the order of the spec.
    pub(crate) fn disk_sizes(&self) -> impl Iterator<Item = ByteSize> {
        self.files.devices.disks.iter().map(Disk::size)
    }
}

impl fmt::Debug for PlannedMachine {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlannedMachine")
            .finish_non_exhaustive()
    }
}
