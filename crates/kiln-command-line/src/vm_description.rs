//! The description of a VM on the command line: a spec file, and flags with precedence over it.

mod flags;

use std::path::PathBuf;

use clap::Args;
use kiln_spec::VmSpec;

use crate::absolute_paths::current_directory;
use crate::failure::Failure;
use crate::runtime_directory::VmDirectory;
use crate::spec_file;
use flags::SpecFlags;

/// The description of a VM on the command line.
#[derive(Debug, Args)]
pub(crate) struct VmDescription {
    /// Spec file of the VM: JSON if the name ends in .json, otherwise TOML. Flags override its
    /// fields.
    #[arg(short, long, value_name = "FILE")]
    file: Option<PathBuf>,
    /// The flags for the fields of the spec.
    #[command(flatten)]
    flags: SpecFlags,
}

impl VmDescription {
    /// Returns the combined spec. The VM and its devices have names, and all paths are absolute.
    pub(crate) fn spec(&self) -> Result<VmSpec, Failure> {
        let from_file = self.file.as_deref().map(spec_file::read).transpose()?;
        let mut spec = self.flags.put_over(from_file.unwrap_or_default())?;
        spec.resolve_paths(&current_directory()?);
        spec.name_devices();
        if spec.name.is_none() {
            spec.name = Some(kiln_vmm::random_name()?);
        }
        Ok(spec)
    }
}

/// Sets the default paths in the directory of the VM, and validates the spec.
pub(crate) fn complete(spec: &mut VmSpec, directory: Option<&VmDirectory>) -> Result<(), Failure> {
    if let (Some(vsock), Some(directory)) = (&mut spec.vsock, directory) {
        vsock.socket.get_or_insert_with(|| directory.vsock_socket());
    }
    Ok(spec.validate()?)
}
