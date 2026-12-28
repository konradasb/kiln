//! `kiln create`: creates a background VM without starting it.

use std::io::Write;

use clap::Args;

use crate::Error;
use crate::image_vm::{ImageArguments, StreamArguments};
use crate::run::create_background_vm;
use crate::vm_description::VmDescription;

/// The arguments of `kiln create`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln create --name web --kernel vmlinux --disk rootfs.ext4
  kiln create -f vm.toml && kiln start web
  kiln create --name db --env POSTGRES_PASSWORD=secret postgres:17

The command prints the name of the VM. `kiln run --detach` creates and starts a VM.")]
pub(crate) struct Create {
    /// The input of a program from an image.
    #[command(flatten)]
    streams: StreamArguments,
    /// The VM.
    #[command(flatten)]
    description: VmDescription,
    /// The container image, if the VM is from one.
    #[command(flatten)]
    image: ImageArguments,
}

impl Create {
    /// Creates the VM, and prints its name.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = create_background_vm(self.description.spec()?, &self.image, &self.streams)?;
        writeln!(output, "{}", vm.directory().name())?;
        Ok(())
    }
}
