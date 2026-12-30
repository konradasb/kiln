//! The process of a child, from its fork to its main function.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::vec::IntoIter;

use kiln_block::{Disk, DiskParts, RingSupply};
use kiln_file_server::{Connection, ServerStarter};
use kiln_hypervisor::Hypervisor;
use kiln_image::{Image, WhenInUse};
use kiln_memory::GuestMemory;
use kiln_net::FrameStream;
use kiln_spec::{SavedClock, VmSpec};
use kiln_vsock::VsockSocket;
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};

use super::parcel::{ConsoleDescription, Description, Parcel, STANDARD_COUNT};
use super::{MAIN, helper};
use crate::console::{ConsoleFiles, ConsoleOutput};
use crate::machine::disk_files::format_of;
use crate::machine::host_files::{DeviceFiles, HostFiles};
use crate::machine::host_hypervisor::open_hypervisor;
use crate::machine::loader::BootFiles;
use crate::machine::pmem_files::{access_to_image, attach_images, error_of_pmem};
use crate::machine::provisions::Groundwork;
use crate::machine::resting::Origin;
use crate::machine::virtio_devices::error_of_disk;
use crate::machine::{MachineError, RestingMachine};
use crate::{RestoredMemory, Vm};

/// The files of a parcel that are not used yet.
struct Files(IntoIter<OwnedFd>);

impl Files {
    /// Returns the next file.
    fn next(&mut self) -> Result<OwnedFd, MachineError> {
        let missing = || MachineError::exhausted("to pass a file to a child");
        self.0
            .next()
            .ok_or_else(|| missing()(ErrorKind::NotFound.into()))
    }

    /// Returns one file for each item, after the conversion by `open`.
    fn for_each<I: IntoIterator, T>(
        &mut self,
        items: I,
        open: impl Fn(I::Item, OwnedFd) -> Result<T, MachineError>,
    ) -> Result<Vec<T>, MachineError> {
        let items = items.into_iter();
        items.map(|item| open(item, self.next()?)).collect()
    }
}

impl Parcel {
    /// Lives as the child: creates its VM, and calls the main function. Returns the exit code.
    pub(super) fn live(self, memory: GuestMemory) -> u8 {
        let Self {
            mut description,
            layers,
            files,
        } = self;
        // The helper has checked this before its start.
        let Some(main) = MAIN.get() else {
            return 1;
        };
        let message = std::mem::take(&mut description.message);
        let mut files = Files(files.into_iter());
        let vm = replace_standard_files(&mut files)
            .and_then(|()| create_vm(description, layers, memory, &mut files));
        main(vm, files.0.collect(), &message)
    }
}

/// Replaces the standard files by those of the parent, as if the parent had forked this process.
fn replace_standard_files(files: &mut Files) -> Result<(), MachineError> {
    let [input, output, error]: [_; STANDARD_COUNT] = [files.next()?, files.next()?, files.next()?];
    dup2_stdin(input)
        .and_then(|()| dup2_stdout(output))
        .and_then(|()| dup2_stderr(error))
        .map_err(|error| MachineError::exhausted("to replace a standard file")(error.into()))
}

/// Creates the VM.
fn create_vm(
    description: Description,
    layers: Vec<Vec<u8>>,
    memory: GuestMemory,
    files: &mut Files,
) -> Result<Vm, MachineError> {
    // SAFETY: the processes that this one forks are its helper and the process for the disk
    // writes. Neither uses the guest memory, and both exit without dropping it.
    unsafe { memory.keep_from_forks()? };
    // This process has not used the hypervisor yet.
    helper::start();
    let hypervisor = open_hypervisor()?;
    let Description {
        state,
        message: _,
        console,
        disks,
        has_starter,
        has_vsock,
        boot_file_count,
        ..
    } = description;
    let console = console.map(|console| open_console(console, files.next()?));
    let sockets = Sockets {
        has_starter,
        has_vsock,
    };
    let host_files = HostFiles {
        console: console.transpose()?,
        panic_target: None,
        devices: devices(&state.spec, disks.into_iter().zip(layers), sockets, files)?,
        groundwork: Groundwork::for_child(Arc::clone(&hypervisor)),
    };
    let images = &host_files.devices.pmem;
    attach_images(&state.spec.pmem, images, &state.pmem, &memory)?;
    let large_bars = state.board.large_bar_window();
    let mut boot_files = (0..boot_file_count).map(|_| files.next().map(File::from));
    let boot_files = boot_files.next().transpose()?.map(|first_program| {
        let initramfs = boot_files.next().transpose()?;
        let hypervisor: &dyn Hypervisor = &*hypervisor;
        BootFiles::from_files(
            &state.spec,
            first_program,
            initramfs,
            large_bars,
            hypervisor,
        )
    });
    let machine = RestingMachine::from_origin(Origin {
        boot_files: boot_files.transpose()?.map(Arc::new),
        state,
        memory: RestoredMemory::from(memory),
        clock: SavedClock::CatchUp,
        files: host_files,
        start: None,
    });
    Vm::from_resting(machine?, None)
}

/// Returns the console with this output file.
fn open_console(
    description: ConsoleDescription,
    output: OwnedFd,
) -> Result<ConsoleFiles, MachineError> {
    let output = ConsoleOutput::file(output.into(), description.keep);
    Ok(ConsoleFiles {
        input: None,
        output: output.map_err(MachineError::exhausted("to use the output file"))?,
        end_key: None,
        written: None,
    })
}

/// The optional sockets of a child.
#[derive(Clone, Copy, Debug)]
struct Sockets {
    /// Whether the child has a connection to the starter of file servers.
    has_starter: bool,
    /// Whether the child has a vsock device.
    has_vsock: bool,
}

/// Returns the files of the devices, in the order in which [`Parcel::pack`] has added them.
fn devices(
    spec: &VmSpec,
    disks: impl Iterator<Item = (kiln_block::DiskDescription, Vec<u8>)>,
    sockets: Sockets,
    files: &mut Files,
) -> Result<DeviceFiles, MachineError> {
    let exhausted = || MachineError::exhausted("to use a file of the parent");
    let disks = spec.disks.iter().zip(disks);
    let disks = disks.map(|(spec, (description, layers))| {
        let own_files = (0..description.file_count()).map(|_| files.next());
        let parts = DiskParts {
            files: own_files.collect::<Result<_, _>>()?,
            description,
            layers,
        };
        let disk = Disk::from_parts(parts, format_of(spec), &spec.referenced_files);
        disk.map_err(|source| error_of_disk(spec, source))
    });
    let disks = disks.collect::<Result<_, MachineError>>()?;
    Ok(DeviceFiles {
        disks,
        rings: Arc::new(RingSupply::until_confinement()),
        networks: files.for_each(&spec.networks, |_, file| {
            let stream = FrameStream::new(UnixStream::from(file));
            Ok(stream.map_err(exhausted())?.into())
        })?,
        shares: files.for_each(&spec.shares, |_, file| {
            Connection::new(file.into()).map_err(exhausted())
        })?,
        starter: sockets
            .has_starter
            .then(|| ServerStarter::from_socket(files.next()?.into()).map_err(exhausted()))
            .transpose()?,
        vsock: sockets
            .has_vsock
            .then(|| {
                let listener = UnixListener::from(files.next()?);
                VsockSocket::from_listener(listener).map_err(exhausted())
            })
            .transpose()?,
        pmem: files.for_each(&spec.pmem, |spec, file| {
            let access = access_to_image(spec);
            let image = Image::from_file(file.into(), access, WhenInUse::Refuse);
            image.map_err(|error| error_of_pmem(spec, error.into()))
        })?,
        // Neither exists on this system.
        host_devices: Vec::new(),
    })
}
