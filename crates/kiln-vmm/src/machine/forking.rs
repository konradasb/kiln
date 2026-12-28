//! Forking of a machine into child processes.
//!
//! The guest memory is a private mapping, so parent and children share it copy-on-write without any
//! preparation. All other parts are created again in the child, from the machine state and from
//! inherited files: KVM does not allow a process to use the VM of another process, and the threads
//! of the parent do not exist in the child.
//!
//! The machine is at rest during the fork, so no thread can leave incomplete data to the child.
#![expect(unsafe_code, reason = "a fork is unsafe")]

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_block::{DiskError, FreezeOutcome, NewOverlay, Settler};
use kiln_host_network::HostNetwork;
use kiln_memory::MemoryError;
use kiln_net::{FrameStream, Tap};
use kiln_shared_directory::SharedDirectory;
use kiln_spec::{
    Metadata, NetworkBackend, NetworkSpec, OnStop, PublishedPort, SavedClock, SerialOutput,
    SerialSpec, VmSpec,
};
use kiln_trace::Span;
use kiln_units::ByteSize;
use kiln_vhost::VhostFile;
use kiln_vsock::{GuestCid, VsockSocket};
use rustix::process::Pid;
use rustix::rand::{GetRandomFlags, getrandom};
use rustix::stdio::{dup2_stdin, dup2_stdout};

use super::host_files::{DeviceFiles, HostFiles, OpenNetwork};
use super::pmem_files::error_of_pmem;
use super::provisions::Groundwork;
use super::resting::Origin;
use super::shares;
use super::virtio_devices::{error_of_disk, error_of_overlay, put_overlay};
use super::{MachineError, MachineState, RestingMachine};
use crate::console::ConsoleFiles;
use crate::lifecycle::replace_lowest_layers;
use crate::{RestoredMemory, Vm};

/// The maximum size of the memory that a single page fault loads. Reading one byte of each piece of
/// this size loads all of the memory.
const PIECE: ByteSize = ByteSize::from_mib(2);

/// The main function of a child process. It receives the VM and the inherited files, and returns
/// the exit code of the process. Only the calling thread exists in the child. The function may use
/// memory of the parent, but no other files of the parent, because they are closed. The function
/// must not wait for a thread of the parent, or for a lock that such a thread can hold. The current
/// trace is that of the fork, until the function leaves it with [`kiln_trace::enter`].
pub type ChildMain<'a> = Box<dyn FnOnce(Result<Vm, MachineError>, Vec<OwnedFd>) -> u8 + 'a>;

/// The description of a child.
pub struct Child<'a> {
    /// The name of the child.
    pub name: String,
    /// The console files, if any. The spec of the child always describes them as a terminal,
    /// because the console of the parent belongs to the parent only.
    pub console: Option<ConsoleFiles>,
    /// The action of the process after a stop of the VM.
    pub on_stop: Option<OnStop>,
    /// The networks of the child: one for each network card of the parent, in the same order.
    pub networks: Vec<ChildNetwork>,
    /// The vsock device of the child. It is required if and only if the parent has a vsock device.
    pub vsock: Option<ChildVsock>,
    /// The metadata of the child. `None` keeps the metadata of the parent.
    pub metadata: Option<Metadata>,
    /// The new overlays: one for each disk of the parent with an overlay, in the same order.
    pub overlays: Vec<NewOverlay>,
    /// Additional files of the child process, which are passed to `run`. All other files except the
    /// standard ones are closed in the child.
    pub files: Vec<OwnedFd>,
    /// The main function, which receives the paused VM or the error.
    pub run: ChildMain<'a>,
}

/// The network of a child's network card.
///
/// The guest keeps the addresses of its parent, so the child requires a separate network. The guest
/// does not detect the change, but its existing connections break, because the new network does not
/// know them.
#[derive(Debug)]
pub enum ChildNetwork {
    /// An automatic network from [`new_host_network`](crate::new_host_network).
    Automatic(HostNetwork),
    /// A tap device with the same MTU as that of the parent.
    ///
    /// The guest keeps its neighbour cache. If the gateway has another MAC address in this network,
    /// the guest needs up to about a minute to detect this.
    Tap {
        /// The name of the tap device.
        name: String,
        /// The tap device.
        tap: Tap,
        /// The files with which the host kernel serves the network card: none, or one for each
        /// queue pair. They must not have an owner yet. The card must have `vhost` in its spec.
        /// Without files, Kiln serves the card of a child.
        vhost: Vec<VhostFile>,
    },
    /// A userspace network from [`start_passt`](crate::start_passt). The parent must have a
    /// userspace network too, because a guest cannot give up the offloads of a tap device while it
    /// is running.
    User {
        /// The connection to passt.
        stream: FrameStream,
        /// The published ports. They must differ from those of the parent, which keeps its ports.
        ports: Vec<PublishedPort>,
    },
}

impl ChildNetwork {
    /// Returns the number of queue pairs.
    pub(crate) fn queue_count(&self) -> usize {
        match self {
            Self::Automatic(network) => network.tap.queue_count(),
            Self::Tap { tap, .. } => tap.queue_count(),
            Self::User { .. } => 1,
        }
    }

    /// Returns the number of files for vhost-net.
    pub(crate) fn vhost_file_count(&self) -> usize {
        match self {
            Self::Tap { vhost, .. } => vhost.len(),
            Self::Automatic(_) | Self::User { .. } => 0,
        }
    }

    /// Returns the files, and describes the network in the spec.
    pub(super) fn open(self, spec: &mut NetworkSpec) -> OpenNetwork {
        spec.ports.clear();
        // The connection belongs to the parent.
        spec.socket = None;
        // A child cannot use the connections of its parent to vhost-net.
        spec.vhost = self.vhost_file_count() != 0;
        match self {
            Self::Automatic(network) => {
                (spec.backend, spec.tap) = (NetworkBackend::Automatic, None);
                network.into()
            }
            Self::Tap { name, tap, vhost } => {
                (spec.backend, spec.tap) = (NetworkBackend::Tap, Some(name));
                OpenNetwork {
                    vhost_files: vhost,
                    ..tap.into()
                }
            }
            Self::User { stream, ports } => {
                (spec.backend, spec.tap) = (NetworkBackend::User, None);
                spec.ports = ports;
                stream.into()
            }
        }
    }
}

/// The vsock device of a child.
///
/// The guest is notified that its connections have been reset and that its CID has changed, and its
/// driver handles both. The guest can connect to the same host programs as before.
#[derive(Debug)]
pub struct ChildVsock {
    /// The Unix socket for connections to the guest.
    pub listener: UnixListener,
    /// The path of the socket. The caller must remove it.
    pub path: PathBuf,
    /// The CID of the guest, or `None` for a random one.
    pub guest_cid: Option<GuestCid>,
}

impl RestingMachine {
    /// Forks this process once for each child. Returns the process IDs, or the error of the host
    /// for each child. `overlays` contains the new overlays of this machine. The remaining work for
    /// durable disks is added to `settlers`, even on failure.
    ///
    /// # Errors
    ///
    /// Fails if the machine state cannot be saved, if memory was lost, if this process has reached
    /// its limit of open files, or if an overlay cannot be frozen. No child exists in these cases,
    /// but some disks may already have new overlays.
    ///
    /// # Safety
    ///
    /// The requirements are those of [`Vm::fork`].
    pub(crate) unsafe fn fork(
        &mut self,
        children: Vec<Child<'_>>,
        overlays: Vec<NewOverlay>,
        settlers: &mut Vec<Settler>,
    ) -> Result<Vec<io::Result<Pid>>, MachineError> {
        self.complete_memory()?;
        self.freeze_disks(overlays, settlers)?;
        // KVM may write to the guest memory while it saves the state, so the state is saved before
        // the fork.
        let state = self.state()?;
        let children = children.into_iter().map(|child| {
            let mut state = state.clone();
            state.spec.name = Some(child.name);
            state.spec.lifecycle.on_stop = child.on_stop;
            // Two VMs cannot write to the same file.
            state.spec.lifecycle.panic_dump = None;
            if child.metadata.is_some() {
                state.spec.metadata = child.metadata;
            }
            state.spec.serial = serial_of(child.console.as_ref(), &state.spec.serial);
            let mut files = self.files_for(child.console, &mut state.spec, child.overlays)?;
            let networks = state.spec.networks.iter_mut().zip(child.networks);
            files.devices.networks = networks.map(|(spec, own)| own.open(spec)).collect();
            if let (Some(spec), Some(own)) = (&mut state.spec.vsock, child.vsock) {
                spec.cid = own.guest_cid.map_or_else(random_cid, Ok)?.number();
                spec.socket = Some(own.path);
                let socket = VsockSocket::from_listener(own.listener);
                files.devices.vsock =
                    Some(socket.map_err(MachineError::exhausted("to use the vsock socket"))?);
            }
            Ok((state, files, child.files, child.run))
        });
        let children: Vec<_> = children.collect::<Result<_, MachineError>>()?;
        self.parts.loader.begin_fork()?;
        let huge_pages = self.memory().huge_pages();
        let forks = children.into_iter();
        let forks = forks
            // SAFETY: the caller guarantees the same.
            .map(|(state, files, own_files, run)| unsafe {
                self.fork_once(state, files, own_files, run)
            })
            .collect();
        self.parts.loader.end_fork(huge_pages);
        Ok(forks)
    }

    /// Forks this process for one child.
    ///
    /// # Safety
    ///
    /// The requirements are those of [`Vm::fork`].
    unsafe fn fork_once(
        &self,
        state: MachineState,
        files: HostFiles,
        own_files: Vec<OwnedFd>,
        run: ChildMain<'_>,
    ) -> io::Result<Pid> {
        let boot_files = self.parts.loader.files();
        let mut kept: Vec<_> = own_files.iter().map(AsFd::as_fd).collect();
        kept.extend(files.files());
        kept.extend(kiln_trace::recording_socket());
        kept.extend(boot_files.into_iter().flat_map(|files| files.files()));
        // File descriptors keep their numbers in the child.
        let mut kept: Vec<_> = kept.iter().map(AsRawFd::as_raw_fd).collect();
        kept.extend(self.memory().descriptors_to_check());
        let main = || {
            let mut span = Span::child("vm.create_child");
            span.set(
                "kiln.vm.name",
                state.spec.name.as_deref().unwrap_or_default(),
            );
            let vm = {
                let _entered = span.enter();
                let (mut state, mut files) = (state, files);
                connect_to_vhost(&mut state.spec.networks, &mut files.devices.networks);
                let machine = RestingMachine::from_origin(Origin {
                    state,
                    memory: RestoredMemory::from(self.memory().clone()),
                    clock: SavedClock::CatchUp,
                    files,
                    boot_files: boot_files.map(Arc::clone),
                    start: None,
                });
                machine.and_then(|machine| Vm::from_resting(machine, None))
            };
            if vm.is_err() {
                span.fail();
            }
            drop(span);
            run(vm, own_files)
        };
        // SAFETY: The new machine uses only the state, the guest memory and the files in `kept`,
        // and the caller guarantees the same for `run`. No other thread is changing any of these,
        // because all threads are waiting, except the console thread, which does not access them.
        // The console thread may be allocating memory, but the caller guarantees that the allocator
        // supports forks, and that no thread starts or ends.
        unsafe { kiln_fork::fork(&kept, main) }
    }

    /// Loads all missing pages of the guest memory. The child has no pager, so it would read zeros
    /// in place of missing pages.
    fn complete_memory(&mut self) -> Result<(), MemoryError> {
        if self.parts.pager.is_some() {
            for range in self.memory().usable_ranges() {
                let mut piece = Some(range.start);
                let end = range.start.checked_add(range.size);
                while let Some(start) = piece.filter(|start| Some(*start) < end) {
                    self.memory().read_bytes(start, &mut [0])?;
                    piece = start.checked_add(PIECE);
                }
            }
            // The pager has no more work. This drop waits for its threads.
            self.parts.pager = None;
            self.memory().check_content()?;
            // Pages that the guest has returned since the restore may still be missing. Their
            // contents are irrelevant.
            self.memory().declare_whole();
        }
        self.memory().check_content()
    }

    /// Freezes the overlays that the guest has written to, and replaces them with new ones.
    fn freeze_disks(
        &mut self,
        overlays: Vec<NewOverlay>,
        settlers: &mut Vec<Settler>,
    ) -> Result<(), MachineError> {
        let disks = self
            .parts
            .io_devices
            .disks
            .iter()
            .zip(&mut self.parts.spec.disks);
        let disks = disks.filter(|(_, spec)| spec.has_overlay());
        for ((disk, spec), new) in disks.zip(overlays) {
            let location = new.location().clone();
            let outcome = disk
                .freeze_overlay(new)
                .map_err(|source| error_of_overlay(spec, source))?;
            if let FreezeOutcome::Frozen { settler } = outcome {
                // A temporary overlay has no path.
                spec.layers.extend(spec.overlay.take());
                put_overlay(spec, location);
                settlers.extend(settler.map(|settler| *settler));
            }
        }
        Ok(())
    }

    /// Replaces the lowest `count` layers of a disk with a merged layer.
    ///
    /// # Errors
    ///
    /// Fails without an effect if the disk cannot use the file.
    pub(crate) fn use_merged_layer(
        &mut self,
        position: usize,
        count: usize,
        path: &Path,
        file: File,
    ) -> Result<(), DiskError> {
        let disk = self.parts.io_devices.disks.get(position);
        let spec = self.parts.spec.disks.get_mut(position);
        if let (Some(disk), Some(spec)) = (disk, spec) {
            disk.use_merged_layer(count, file)?;
            replace_lowest_layers(spec, count, path.to_owned());
        }
        Ok(())
    }

    /// Returns the files of a child: duplicates of this machine's files, the console, the new
    /// overlays, and connections to forks of the file servers. Adds the paths of the overlays to
    /// the spec of the child.
    fn files_for(
        &self,
        console: Option<ConsoleFiles>,
        spec: &mut VmSpec,
        overlays: Vec<NewOverlay>,
    ) -> Result<HostFiles, MachineError> {
        let mut overlays = overlays.into_iter().peekable();
        let disks = self.parts.io_devices.disks.iter().zip(&mut spec.disks);
        let disks = disks.map(|(disk, spec)| {
            let new = overlays.next_if(|_| spec.has_overlay());
            let location = new.as_ref().map(|new| new.location().clone());
            let shared = disk
                .share_disk(new)
                .map_err(|source| error_of_disk(spec, source))?;
            if let Some(location) = location {
                put_overlay(spec, location);
            }
            Ok(shared)
        });
        let rings = self.parts.io_devices.rings.for_child();
        // The child inherits the mappings of the images with the guest memory.
        let images = self.parts.io_devices.pmem.iter().zip(&self.parts.spec.pmem);
        let images = images.map(|(device, spec)| {
            let shared = device.image().share();
            shared.map_err(|source| error_of_pmem(spec, source.into()))
        });
        Ok(HostFiles {
            groundwork: Groundwork::for_child(Arc::clone(&self.parts.kvm)),
            console,
            panic_dump: None,
            devices: DeviceFiles {
                disks: disks.collect::<Result<_, MachineError>>()?,
                rings: Arc::new(rings.map_err(MachineError::exhausted("to connect a child"))?),
                networks: Vec::new(),
                shares: shares::for_each(
                    &self.parts.spec,
                    &self.parts.io_devices.shares,
                    SharedDirectory::fork_server,
                )?,
                vsock: None,
                pmem: images.collect::<Result<_, MachineError>>()?,
                // A forkable machine has none.
                host_devices: Vec::new(),
            },
        })
    }
}

/// Forks a process that makes the frozen layers durable, so that neither this VM nor its children
/// wait for the storage. Returns the process, or `None` if there is no work. If the fork fails,
/// this process does the work itself and returns `None`.
///
/// # Safety
///
/// The allocator of the program must support forks.
pub(crate) unsafe fn settle_in_the_background(settlers: Vec<Settler>) -> Option<Pid> {
    if settlers.is_empty() {
        return None;
    }
    let kept = settlers.iter().flat_map(Settler::files);
    let kept: Vec<_> = kept.map(|file| file.as_raw_fd()).collect();
    let mut settlers = Some(settlers);
    let main = || {
        if let Some(settlers) = &settlers {
            release_input_and_output(settlers);
        }
        settlers.take().map_or(0, settle)
    };
    // SAFETY: The function uses only its settlers, whose files are in `kept`, and whose overlays no
    // other thread uses. In addition, it only writes to the log and allocates memory, which the
    // caller guarantees to be possible.
    let process = unsafe { kiln_fork::fork(&kept, main) };
    match process {
        Ok(process) => Some(process),
        Err(error) => {
            log::warn!(
                "cannot fork a process for the disk writes, so the VM waits for them: {error}"
            );
            settlers.take().map(settle);
            None
        }
    }
}

/// Replaces standard input and output, which this process does not use, with a file of a settler.
/// Otherwise, a program that waits for the end of these streams would wait for this process.
fn release_input_and_output(settlers: &[Settler]) {
    let mut files = settlers.iter().flat_map(Settler::files);
    if let Some(file) = files.next()
        && let Err(error) = dup2_stdin(file).and_then(|()| dup2_stdout(file))
    {
        log::debug!("cannot replace the standard streams: {error}");
    }
}

/// Makes the layers durable, and waits for the completion. Returns the exit code for a separate
/// process.
pub(crate) fn settle(settlers: Vec<Settler>) -> u8 {
    let mut code = 0;
    for settler in settlers {
        if let Err(error) = settler.run() {
            log::error!("cannot make the disks of a forked VM durable: {error}");
            code = 1;
        }
    }
    code
}

/// Connects the network cards of a child to vhost-net. The connections belong to the calling
/// process, which must therefore be that of the child. If the host refuses a connection, for
/// example because of a limit on the number of threads, Kiln serves the card.
fn connect_to_vhost(cards: &mut [NetworkSpec], networks: &mut [OpenNetwork]) {
    for (card, network) in cards.iter_mut().zip(networks) {
        if let Err(error) = network.connect_to_vhost() {
            let id = card.id.as_deref().unwrap_or_default();
            log::warn!("Kiln serves the network card `{id}` itself: {error}");
            card.vhost = false;
        }
    }
}

/// Returns the console settings for the spec of a child.
fn serial_of(console: Option<&ConsoleFiles>, of_parent: &SerialSpec) -> SerialSpec {
    let Some(console) = console else {
        return SerialSpec {
            output: SerialOutput::None,
            ..SerialSpec::default()
        };
    };
    SerialSpec {
        output: SerialOutput::Terminal,
        path: None,
        keep: console.output.kept_size(),
        rate_limit: of_parent.rate_limit,
    }
}

/// Returns a random CID, which is very likely unique.
fn random_cid() -> Result<GuestCid, MachineError> {
    loop {
        let mut random = [0; 4];
        getrandom(&mut random, GetRandomFlags::empty())
            .map_err(|error| MachineError::exhausted("to provide random numbers")(error.into()))?;
        // Only four values are invalid.
        if let Ok(cid) = GuestCid::new(u32::from_ne_bytes(random)) {
            return Ok(cid);
        }
    }
}
