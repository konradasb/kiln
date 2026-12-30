//! The process of a child, from its fork to its main function.

use std::fs::File;
use std::io::{ErrorKind, PipeReader, Read};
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
use kiln_trace::TraceContext;
use kiln_vsock::VsockSocket;
use rustix::stdio::{dup2_stderr, dup2_stdin, dup2_stdout};

use super::super::create_in_span;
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
    /// Lives as the child: creates its VM, and calls the main function once the helper has
    /// confirmed that the parent knows this process. Returns the exit code.
    pub(super) fn live(self, memory: GuestMemory, confirmations: &PipeReader) -> u8 {
        let Self {
            mut description,
            layers,
            mut files,
        } = self;
        // The helper has checked this before its start.
        let Some(main) = MAIN.get() else {
            return 1;
        };
        let message = std::mem::take(&mut description.message);
        // The main function needs its files after an error too, to report it.
        let own_files = take_last(&mut files, description.own_file_count);
        let mut files = Files(files.into_iter());
        let trace = description.trace.as_deref().and_then(TraceContext::parse);
        let name = description.state.spec.name.clone();
        let vm = {
            let _of_fork = kiln_trace::enter(trace);
            create_in_span(name.as_deref(), || {
                replace_standard_files(&mut files)?;
                create_vm(description, layers, memory, &mut files)
            })
        };
        if !is_confirmed(confirmations) {
            return 1;
        }
        main(vm, own_files, &message)
    }
}

/// Waits until the parent knows one more child. Returns false if the helper has ended before that.
fn is_confirmed(mut confirmations: &PipeReader) -> bool {
    confirmations.read_exact(&mut [0]).is_ok()
}

/// Removes the last files, and returns them in their order.
fn take_last(files: &mut Vec<OwnedFd>, count: usize) -> Vec<OwnedFd> {
    files.split_off(files.len().saturating_sub(count))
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

#[cfg(test)]
mod tests {
    use std::io::{Write, pipe};
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn each_child_needs_a_confirmation() {
        let (confirmations, mut helper) = pipe().unwrap();
        helper.write_all(&[1; 2]).unwrap();
        drop(helper);
        let children = [(); 3].map(|()| is_confirmed(&confirmations));
        assert_eq!(children, [true, true, false]);
    }

    #[test]
    fn the_last_files_are_for_the_main_function() {
        let null = || OwnedFd::from(File::open("/dev/null").unwrap());
        let mut files: Vec<_> = (0..5).map(|_| null()).collect();
        let numbers = |files: &[OwnedFd]| files.iter().map(AsRawFd::as_raw_fd).collect::<Vec<_>>();
        let all = numbers(&files);
        let own = take_last(&mut files, 2);
        assert_eq!(
            (numbers(&files), numbers(&own)),
            (all[..3].into(), all[3..].into())
        );
        assert_eq!(take_last(&mut files, 9).len(), 3);
    }
}
