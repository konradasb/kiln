//! Everything that a child needs from its parent, except the guest memory.

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use kiln_block::{Disk, DiskDescription, DiskParts};
use kiln_units::ByteSize;
use serde::{Deserialize, Serialize};

use super::super::PreparedChild;
use crate::console::ConsoleFiles;
use crate::machine::loader::BootFiles;
use crate::machine::virtio_devices::error_of_disk;
use crate::machine::{MachineError, MachineState};

/// The number of standard files.
pub(super) const STANDARD_COUNT: usize = 3;

/// The size of the number before the description, in bytes.
const SIZE_SIZE: usize = size_of::<u64>();

/// The state and the open files of a child.
#[derive(Debug)]
pub(super) struct Parcel {
    /// The parts that are neither files nor disk layers.
    pub(super) description: Description,
    /// The layers of each disk.
    pub(super) layers: Vec<Vec<u8>>,
    /// The files, in this order: the standard files of the parent, the console, the disks, the
    /// networks, the shared directories, the starter of file servers, the vsock socket, the images
    /// of the pmem devices, the boot files, and the files for the main function.
    pub(super) files: Vec<OwnedFd>,
}

/// The parts of a parcel that are neither files nor disk layers.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Description {
    /// The state of the machine, with the spec of the child.
    pub(super) state: MachineState,
    /// The message for the main function.
    pub(super) message: Vec<u8>,
    /// The trace of the fork, in the format of the header `traceparent`.
    pub(super) trace: Option<String>,
    /// The console, if the child has one.
    pub(super) console: Option<ConsoleDescription>,
    /// The disks.
    pub(super) disks: Vec<DiskDescription>,
    /// The size of the layers of each disk, in bytes.
    layer_sizes: Vec<usize>,
    /// Whether the child can start file servers for directories that are added to it.
    pub(super) has_starter: bool,
    /// Whether the child has a vsock device.
    pub(super) has_vsock: bool,
    /// The number of boot files, or zero if the guest cannot reboot.
    pub(super) boot_file_count: usize,
    /// The number of files for the main function.
    pub(super) own_file_count: usize,
}

/// The console of a child.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct ConsoleDescription {
    /// The size of the newest output that the file keeps.
    pub(super) keep: Option<ByteSize>,
}

impl Parcel {
    /// Returns the parcel of a child.
    ///
    /// # Errors
    ///
    /// Fails if this process has too many open files, or if the console has an input or reports
    /// its last write, which only the parent could use.
    pub(super) fn pack(
        child: PreparedChild<'_>,
        boot_files: Option<&BootFiles>,
    ) -> Result<Self, MachineError> {
        let PreparedChild {
            state,
            files: host_files,
            own_files,
            run,
        } = child;
        let exhausted = || MachineError::exhausted("to pass a file to a child");
        let duplicates = |files: Vec<BorrowedFd<'_>>| {
            let duplicates = files.into_iter().map(|file| file.try_clone_to_owned());
            let duplicates: Result<Vec<_>, _> = duplicates.collect();
            duplicates.map_err(exhausted())
        };
        let (input, output, error) = (io::stdin(), io::stdout(), io::stderr());
        let mut files = duplicates(vec![input.as_fd(), output.as_fd(), error.as_fd()])?;
        let console = host_files.console.as_ref();
        let console = console.map(describe_console).transpose();
        let console = console.map_err(exhausted())?;
        let of_console = host_files.console.iter().flat_map(ConsoleFiles::files);
        files.extend(duplicates(of_console.collect())?);

        let devices = &host_files.devices;
        let disks = devices.disks.iter().zip(&state.spec.disks);
        let disks = disks.map(|(disk, spec)| {
            let parts = Disk::to_parts(disk);
            parts.map_err(|source| error_of_disk(spec, source))
        });
        let mut layers = Vec::new();
        let mut descriptions = Vec::new();
        for disk in disks {
            let disk: DiskParts = disk?;
            files.extend(disk.files);
            layers.push(disk.layers);
            descriptions.push(disk.description);
        }
        let networks = devices.networks.iter();
        let others = networks
            .flat_map(|network| network.link.files())
            .chain(devices.shares.iter().map(AsFd::as_fd))
            .chain(devices.starter.iter().map(AsFd::as_fd))
            .chain(devices.vsock.iter().map(AsFd::as_fd))
            .chain(devices.pmem.iter().map(|image| image.file().as_fd()));
        files.extend(duplicates(others.collect())?);
        let boot_files: Vec<_> = boot_files.iter().flat_map(|files| files.files()).collect();
        let boot_file_count = boot_files.len();
        files.extend(duplicates(boot_files)?);
        let own_file_count = own_files.len();
        files.extend(own_files);
        Ok(Self {
            description: Description {
                state,
                message: run.into_owned(),
                trace: kiln_trace::current().map(|context| context.to_string()),
                console,
                disks: descriptions,
                layer_sizes: layers.iter().map(Vec::len).collect(),
                has_starter: devices.starter.is_some(),
                has_vsock: devices.vsock.is_some(),
                boot_file_count,
                own_file_count,
            },
            layers,
            files,
        })
    }

    /// Returns the state of the machine.
    pub(super) fn state(&self) -> &MachineState {
        &self.description.state
    }

    /// Returns everything except the files as bytes: the size of the description, the description,
    /// and the layers of all disks.
    pub(super) fn to_bytes(&self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; SIZE_SIZE];
        serde_json::to_writer(&mut bytes, &self.description)?;
        let size = bytes.len().saturating_sub(SIZE_SIZE);
        let size = u64::try_from(size).map_err(io::Error::other)?;
        for (byte, value) in bytes.iter_mut().zip(size.to_le_bytes()) {
            *byte = value;
        }
        for layers in &self.layers {
            bytes.extend_from_slice(layers);
        }
        Ok(bytes)
    }

    /// Returns the parcel with these bytes and files.
    ///
    /// # Errors
    ///
    /// Fails if the bytes do not come from [`Self::to_bytes`].
    pub(super) fn from_bytes(bytes: &[u8], files: Vec<OwnedFd>) -> io::Result<Self> {
        let invalid = || io::Error::from(ErrorKind::InvalidData);
        let (size, bytes) = bytes.split_first_chunk().ok_or_else(invalid)?;
        let size = usize::try_from(u64::from_le_bytes(*size)).map_err(|_| invalid())?;
        let (description, mut bytes) = bytes.split_at_checked(size).ok_or_else(invalid)?;
        let description: Description = serde_json::from_slice(description)?;
        let layers = description.layer_sizes.iter().map(|size| {
            let (layers, rest) = bytes.split_at_checked(*size).ok_or_else(invalid)?;
            bytes = rest;
            Ok(layers.to_vec())
        });
        Ok(Self {
            layers: layers.collect::<io::Result<_>>()?,
            description,
            files,
        })
    }
}

/// Describes the console of a child.
fn describe_console(console: &ConsoleFiles) -> io::Result<ConsoleDescription> {
    if console.input.is_some() || console.end_key.is_some() || console.written.is_some() {
        let problem = "the console of a child has only an output on macOS";
        return Err(io::Error::new(ErrorKind::Unsupported, problem));
    }
    Ok(ConsoleDescription {
        keep: console.output.kept_size(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bytes_are_an_error() {
        let size = |size: u64| size.to_le_bytes().to_vec();
        for invalid in [
            Vec::new(),
            size(0),
            size(5),
            size(u64::MAX),
            [size(2), b"{}".to_vec()].concat(),
        ] {
            Parcel::from_bytes(&invalid, Vec::new()).unwrap_err();
        }
    }
}
