//! `kiln balloon`: the memory that a guest returns to the host.

use std::io::{self, Write};

use clap::Args;
use kiln_api::{BalloonStatus, UpdateVm};
use kiln_spec::BalloonOverrides;
use kiln_units::ByteSize;

use crate::Error;
use crate::named_vm::NamedVm;
use crate::output_format::{Format, write_document};

/// The arguments of `kiln balloon`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln run --detach --name web --set balloon.size=0B -f vm.toml
  kiln balloon web --size 256MiB
  kiln balloon web --output json | jq .guest.available")]
pub(crate) struct ShowBalloon {
    /// Name of the VM, a unique prefix of it, HOST/VM, or the URL of a remote VM. The spec must have a
    /// `balloon`.
    #[arg(value_name = "VM")]
    name: String,
    /// New target size of the balloon. The host reclaims this much guest memory.
    #[arg(long)]
    size: Option<ByteSize>,
    /// Output format.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
}

impl ShowBalloon {
    /// Changes the size of the balloon if requested, and prints its state.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        if self.size.is_some() {
            let balloon = Some(BalloonOverrides { size: self.size });
            vm.client().update(&UpdateVm {
                balloon,
                ..UpdateVm::default()
            })?;
        }
        let balloon = vm.client().balloon()?;
        match self.output {
            Format::Table => write_lines(output, &balloon)?,
            Format::Json => write_document(output, &balloon)?,
        }
        Ok(())
    }
}

/// Writes a line for each known value.
fn write_lines(output: &mut dyn Write, balloon: &BalloonStatus) -> io::Result<()> {
    let size = |size: ByteSize| Some(size.to_string());
    let guest = balloon.guest.unwrap_or_default();
    let count = |count: Option<u64>| count.map(|count| count.to_string());
    let lines = [
        ("size", size(balloon.size)),
        ("actual size", size(balloon.actual_size)),
        ("guest total", guest.total.and_then(size)),
        ("guest free", guest.free.and_then(size)),
        ("guest available", guest.available.and_then(size)),
        ("guest file caches", guest.file_caches.and_then(size)),
        ("guest swapped in", guest.swapped_in.and_then(size)),
        ("guest swapped out", guest.swapped_out.and_then(size)),
        ("guest major faults", count(guest.major_faults)),
        ("guest minor faults", count(guest.minor_faults)),
        (
            "guest out-of-memory kills",
            count(guest.out_of_memory_kills),
        ),
    ];
    for (name, value) in lines {
        if let Some(value) = value {
            writeln!(output, "{name:25}  {value}")?;
        }
    }
    Ok(())
}
