//! `kiln device`: adds devices to a running VM, and removes them.

#[cfg(target_os = "linux")]
mod add;

use std::io::Write;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;

use crate::Error;
use crate::failure::Failure;
use crate::named_vm::NamedVm;
#[cfg(target_os = "linux")]
use add::Add;

/// The arguments of `kiln device`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln run --detach --name web --set lifecycle.hotplug=true -f vm.toml
  kiln device add web --disk data.img                       # disk1
  kiln device add web --net tap1                            # net1
  kiln device add web --share /src                          # share0
  kiln device add web --vhost-user type=block,socket=/s     # vhost0
  kiln device add web --pmem tools.ext4                     # pmem0
  kiln device add web --host-device 0000:01:00.0            # host0
  kiln device rm web disk1 net1 share0 pmem0 host0

The spec of the VM must have `lifecycle.hotplug = true`.")]
pub(crate) struct Devices {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln device`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Add disks, network cards, shared directories, vhost-user devices, pmem devices and PCI
    /// devices of the host to a running VM.
    #[cfg(target_os = "linux")]
    Add(Add),
    /// Remove disks, network cards, shared directories, vhost-user devices, pmem devices and PCI
    /// devices of the host from a running VM.
    #[command(name = "rm")]
    Remove(Remove),
}

impl Devices {
    /// Runs the subcommand.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(unused_variables, reason = "only `add` has an output")
    )]
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match &self.command {
            #[cfg(target_os = "linux")]
            Command::Add(add) => add.run(output),
            Command::Remove(remove) => remove.run(),
        }
    }
}

/// The arguments of `kiln device rm`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln device rm web disk1
  kiln device rm web disk1 net1 --timeout 60

Unmount the file systems of a disk, a shared directory and a pmem device in the guest first. The
command requests the guest to release the devices, and waits until it has done so. After the time
limit, the request stays in effect. A failure for one device does not affect the others.")]
struct Remove {
    /// Name of the VM, a unique prefix of it, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
    /// IDs of the devices, and tags of the shared directories. `kiln inspect` prints them.
    #[arg(required = true, value_name = "ID")]
    ids: Vec<String>,
    /// Time limit for the guest, in seconds.
    #[arg(long, value_name = "SECONDS", default_value = "10")]
    timeout: u32,
}

impl Remove {
    /// Requests the removal of all devices, and waits for the guest. A failure for one device does
    /// not affect the others.
    fn run(&self) -> Result<(), Error> {
        let vm = NamedVm::find(&self.name)?;
        let spec = vm.vm()?.spec;
        let mut failures = Vec::new();
        let mut requested = Vec::new();
        for id in &self.ids {
            match vm.client().request_removal(id, &spec) {
                Ok(()) => requested.push(id),
                Err(failure) => failures.push(failure),
            }
        }
        let started = Instant::now();
        let timeout = Duration::from_secs(self.timeout.into());
        for id in requested {
            let rest = timeout.saturating_sub(started.elapsed());
            let released = vm.client().wait_for_removal(id, &spec, rest);
            failures.extend(released.err().map(|error| match error {
                ClientError::TimedOut => not_released(vm.label(), id, self.timeout),
                error => vm.client().failure(error),
            }));
        }
        if let NamedVm::Background(vm) = &vm {
            failures.extend(vm.record_devices().err());
        }
        Error::unless_empty(failures)
    }
}

/// Returns the failure for a guest that keeps a device.
fn not_released(vm: &str, id: &str, seconds: u32) -> Failure {
    Failure {
        code: ErrorCode::DeviceNotReleased,
        detail: format!("the guest of `{vm}` has not released `{id}` within {seconds} s"),
        fix: Some(
            "check that the guest has booted and does not use the device, and repeat the command"
                .to_owned(),
        ),
    }
}
