//! Boots a VM from a kernel and a disk, waits for a while, and deletes the VM.
//!
//! ```console
//! $ cargo run -p kiln-sdk --example run_vm -- vmlinux rootfs.ext4
//! ```
#![forbid(unsafe_code)]

use std::error::Error;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::{env, fs, process, thread};

use kiln_sdk::spec::VmSpec;
use kiln_sdk::{Client, CreateVm};

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args_os().skip(1).map(PathBuf::from);
    let (Some(kernel), Some(disk)) = (arguments.next(), arguments.next()) else {
        return Err("usage: run_vm KERNEL DISK".into());
    };
    // A spec can be read from a file or built from fields.
    let mut spec = VmSpec::from_toml(include_str!("vm.toml"))?;
    spec.boot.kernel = Some(fs::canonicalize(kernel)?);
    if let Some(root) = spec.disks.first_mut() {
        root.path = fs::canonicalize(disk)?;
    }

    // The console output appears in this terminal, because the `kiln` process inherits the standard
    // output.
    let socket = env::temp_dir().join(format!("run-vm-{}.sock", process::id()));
    let (client, mut kiln) = Client::launch(&mut Command::new("kiln"), &socket)?;
    let vm = client.create(&CreateVm::new(spec).started());
    let vm = vm.inspect_err(|_| drop(kiln.kill()))?;
    thread::sleep(Duration::from_secs(5));

    let vm = client.vm(&vm.name)?;
    eprintln!("{} is {:?} in process {}", vm.name, vm.state, vm.process.id);
    client.delete(&vm.name)?;
    kiln.wait()?;
    Ok(())
}
