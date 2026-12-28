//! `kiln resize`: changes the number of vCPUs, the memory size and the disk sizes of a running VM.

use clap::{ArgGroup, Args};
use kiln_api::{CpuUpdate, DiskUpdate, MemoryUpdate, UpdateVm};
use kiln_units::ByteSize;

use crate::Error;
use crate::named_vm::NamedVm;

/// The arguments of `kiln resize`.
#[derive(Debug, Args)]
#[command(group = ArgGroup::new("resources").required(true).multiple(true))]
#[command(after_help = "\
Examples:
  kiln run --detach --name web --memory 1GiB --set memory.max=8GiB -f vm.toml
  kiln resize web --memory 4GiB
  kiln inspect web | jq .memory.size                # progress
  kiln resize web --disk disk0=20GiB                # then run resize2fs in the guest

  kiln run --detach --name ci --set cpu.max=8 -f vm.toml
  kiln resize ci --cpus 8")]
pub(crate) struct Resize {
    /// Name of the VM, a unique prefix of it, HOST/VM, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
    /// New number of vCPUs, up to `cpu.max` in the spec. The guest releases vCPUs asynchronously.
    #[arg(long, value_name = "COUNT", group = "resources")]
    cpus: Option<u32>,
    /// New memory size, between the size at boot and `memory.max` in the spec. The guest adapts
    /// asynchronously, and keeps memory that it cannot free.
    #[arg(long, value_name = "SIZE", group = "resources")]
    memory: Option<ByteSize>,
    /// New size of a disk, by its ID. Kiln extends the overlay of a disk, or else the file of a
    /// writable disk. Resize a block device, or shrink a file, before you run this command. Can be
    /// repeated.
    #[arg(long = "disk", value_name = "ID=SIZE", value_parser = parse_disk, group = "resources")]
    disks: Vec<(String, ByteSize)>,
}

impl Resize {
    /// Requests the new sizes. The guest may not have adapted when this returns.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let cpu = self.cpus.map(|count| CpuUpdate { count: Some(count) });
        let memory = self.memory.map(|size| MemoryUpdate { size: Some(size) });
        let disks = self.disks.iter().map(|(id, size)| {
            let size = Some(*size);
            (
                id.clone(),
                DiskUpdate {
                    size,
                    ..DiskUpdate::default()
                },
            )
        });
        vm.client().update(&UpdateVm {
            cpu,
            memory,
            disks: disks.collect(),
            ..UpdateVm::default()
        })?;
        Ok(())
    }
}

/// Parses the ID of a disk and its size.
fn parse_disk(text: &str) -> Result<(String, ByteSize), String> {
    let (id, size) = text
        .split_once('=')
        .filter(|(id, _)| !id.is_empty())
        .ok_or_else(|| {
            format!("expected the ID and the size of a disk, such as disk0=20GiB, not {text}")
        })?;
    let size = size
        .parse::<ByteSize>()
        .map_err(|error| error.to_string())?;
    Ok((id.to_owned(), size))
}
