//! Forking of a machine into child processes.
//!
//! Parent and children share the guest memory copy-on-write. All other parts are created again in
//! the child, from the machine state and from files of the parent: neither KVM nor
//! Hypervisor.framework allows a process to use the VM of another process, and the threads of the
//! parent do not exist in the child.
//!
//! The modules `linux` and `macos` create the processes. On Linux, each child is a fork of the VM
//! process, and inherits the memory and the files. On macOS, another process creates the children,
//! and receives both.
//!
//! The machine is at rest during the fork, so no thread can leave incomplete data to the child.
#![expect(unsafe_code, reason = "a fork is unsafe")]

mod child_networks;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod missing_memory;

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kiln_block::{DiskError, FreezeOutcome, NewOverlay, Settler, WhenFull, settle_all};
use kiln_file_server::ServerStarter;
use kiln_memory::MemoryError;
use kiln_random::random_bytes;
use kiln_shared_directory::SharedDirectory;
use kiln_spec::{Metadata, OnStop, SerialOutput, SerialSpec, VmSpec};
use kiln_trace::Span;
use kiln_vsock::{GuestCid, VsockSocket};
use rustix::process::Pid;
use rustix::stdio::{dup2_stdin, dup2_stdout};

use super::host_files::{DeviceFiles, HostFiles};
use super::pmem_files::error_of_pmem;
use super::provisions::Groundwork;
use super::shares;
use super::virtio_devices::{error_of_disk, error_of_overlay, put_overlay};
use super::{MachineError, MachineState, RestingMachine};
use crate::Vm;
use crate::console::ConsoleFiles;
use crate::lifecycle::replace_lowest_layers;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

pub use child_networks::ChildNetwork;
pub use system::ChildMain;
pub(crate) use system::confine_with_helper;
#[cfg(target_os = "macos")]
pub use system::{MainOfChildren, set_main_of_children};
pub(super) use system::{require_helper, start_helper};

/// A child whose process does not exist yet.
struct PreparedChild<'a> {
    /// The state, with the spec of the child.
    state: MachineState,
    /// The files of the machine.
    files: HostFiles,
    /// The files for the main function.
    own_files: Vec<OwnedFd>,
    /// The main function.
    run: ChildMain<'a>,
}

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
    /// The main function, which receives the paused VM or the error. On macOS, this is the message
    /// for the main function of all children.
    pub run: ChildMain<'a>,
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
    /// The requirements are those of [`Vm::fork`](crate::Vm::fork).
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
            // Two VMs cannot write to the same files.
            state.spec.lifecycle.panic_dump = None;
            state.spec.lifecycle.panic_snapshot = None;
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
            Ok(PreparedChild {
                state,
                files,
                own_files: child.files,
                run: child.run,
            })
        });
        let children: Vec<_> = children.collect::<Result<_, MachineError>>()?;
        self.parts.loader.begin_fork()?;
        let huge_pages = self.memory().huge_pages();
        // SAFETY: the caller guarantees the same.
        let forks = unsafe { system::fork_all(self, children) };
        self.parts.loader.end_fork(huge_pages);
        forks
    }

    /// Loads all missing pages of the guest memory. The child has no pager, so it would read zeros
    /// in place of missing pages.
    fn complete_memory(&mut self) -> Result<(), MemoryError> {
        if self.parts.pager.is_some() {
            missing_memory::load(self.memory())?;
            // The pager has no more work. This drop waits for its threads.
            self.parts.pager = None;
            self.memory().check_content()?;
            // Pages that the guest has returned since the restore may still be missing. Their
            // contents are irrelevant.
            self.memory().declare_complete();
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
        let starter = self.parts.io_devices.starter.as_ref();
        let starter = starter.map(ServerStarter::for_child).transpose();
        // The child inherits the mappings of the images with the guest memory.
        let images = self.parts.io_devices.pmem.iter().zip(&self.parts.spec.pmem);
        let images = images.map(|(device, spec)| {
            let shared = device.image().share();
            shared.map_err(|source| error_of_pmem(spec, source.into()))
        });
        Ok(HostFiles {
            groundwork: Groundwork::for_child(Arc::clone(&self.parts.hypervisor)),
            console,
            panic_target: None,
            devices: DeviceFiles {
                disks: disks.collect::<Result<_, MachineError>>()?,
                rings: Arc::new(rings.map_err(MachineError::exhausted("to connect a child"))?),
                networks: Vec::new(),
                shares: shares::for_each(
                    &self.parts.spec,
                    &self.parts.io_devices.shares,
                    SharedDirectory::fork_server,
                )?,
                starter: starter.map_err(MachineError::exhausted("to connect a child"))?,
                vsock: None,
                pmem: images.collect::<Result<_, MachineError>>()?,
                // A forkable machine has none.
                host_devices: Vec::new(),
            },
        })
    }
}

/// Creates the VM of a child, in this process, as a part of the current trace. `name` is that of
/// the VM.
fn create_in_span(
    name: Option<&str>,
    create: impl FnOnce() -> Result<Vm, MachineError>,
) -> Result<Vm, MachineError> {
    let mut span = Span::child("vm.create_child");
    span.set("kiln.vm.name", name.unwrap_or_default());
    let _entered = span.enter();
    create().inspect_err(|_| span.fail())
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
        let settlers = settlers.take();
        settlers.map_or(0, |settlers| settle(settlers, WhenFull::Wait))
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
            // A full file system must not block the VM for long.
            let settlers = settlers.take();
            settlers.map(|settlers| settle(settlers, WhenFull::Fail));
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
fn settle(settlers: Vec<Settler>, when_full: WhenFull) -> u8 {
    let mut code = 0;
    settle_all(settlers, when_full, |error| {
        log::error!("cannot make the disks of a forked VM durable: {error}");
        code = 1;
    });
    code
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
        let random =
            random_bytes().map_err(MachineError::exhausted("to provide random numbers"))?;
        // Only four values are invalid.
        if let Ok(cid) = GuestCid::new(u32::from_ne_bytes(random)) {
            return Ok(cid);
        }
    }
}
