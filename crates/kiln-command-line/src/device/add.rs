//! `kiln device add`: adds devices to a running VM.

use std::env;
use std::io::Write;

use clap::{ArgGroup, Args};
use kiln_spec::VmSpec;

use crate::Error;
use crate::background::BackgroundVm;
use crate::device_flags::DeviceFlags;
use crate::failure::{Failure, host_failure};
use crate::field_flags::Fields;
use crate::printed_names::PrintedNames;
use crate::vm_at_socket;

/// The arguments of `kiln device add`.
#[derive(Debug, Args)]
#[command(group = ArgGroup::new("devices").required(true).multiple(true))]
#[command(after_help = "\
Examples:
  kiln device add web --disk data.img
  kiln device add web --disk id=data,path=data.img,overlay=web-data.overlay
  kiln device add web --net tap1
  kiln device add web --net                                 # a network that Kiln creates
  kiln device add web --share path=/src,read_only=true      # a shared directory
  kiln device add web --vhost-user type=block,socket=/s     # a device of another process
  kiln device add web --pmem path=tools.ext4,read_only=true # a pmem device
  kiln device add web --host-device 0000:01:00.0            # a PCI device of the host

The command prints the IDs of the new devices. The ID of a shared directory is its tag. The guest
detects the devices without a rescan. It has to mount the file system of a disk, a shared directory
and a pmem device, and to configure the address of a network card, itself.")]
pub(super) struct Add {
    /// Name of the VM, or a unique prefix of it.
    #[arg(value_name = "VM")]
    name: String,
    /// Add a disk: a path, or fields as in `kiln run --disk`. Can be repeated.
    #[arg(long = "disk", value_name = "PATH|FIELDS", group = "devices")]
    disks: Vec<Fields>,
    /// Add a network card: a tap device, or fields as in `kiln run --net`. Without a value, Kiln
    /// creates a network, which requires root. Can be repeated.
    #[arg(
        long = "net",
        value_name = "TAP|FIELDS",
        num_args = 0..=1,
        default_missing_value = "backend=automatic",
        group = "devices"
    )]
    networks: Vec<Fields>,
    /// Add a shared directory: a path, or fields as in `kiln run --share`. The guest mounts the
    /// directory with `mount -t virtiofs TAG /mnt`. Can be repeated.
    #[arg(long = "share", value_name = "PATH|FIELDS", group = "devices")]
    shares: Vec<Fields>,
    /// Add a device that another process implements: fields as in `kiln run --vhost-user`, such as
    /// `type=block,socket=disk.sock`. The spec of the VM must also have `memory.shared = true`. Can
    /// be repeated.
    #[arg(long = "vhost-user", value_name = "FIELDS", group = "devices")]
    vhost_user: Vec<Fields>,
    /// Add an image that the guest accesses as persistent memory: a path, or fields as in `kiln run
    /// --pmem`. Can be repeated.
    #[arg(long = "pmem", value_name = "PATH|FIELDS", group = "devices")]
    pmem: Vec<Fields>,
    /// Add a PCI device of the host, which must be bound to `vfio-pci`: its address, or fields as
    /// in `kiln run --host-device`. Can be repeated.
    #[arg(long = "host-device", value_name = "ADDRESS|FIELDS", group = "devices")]
    host_devices: Vec<Fields>,
}

impl Add {
    /// Adds the devices one after the other, and prints the ID of each.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        vm_at_socket::refuse(
            &self.name,
            "add the device with an SDK, or with a request such as `PUT /v1/vms/NAME/disks/ID`",
        )?;
        let vm = BackgroundVm::named(&self.name)?;
        let mut names = PrintedNames::new(output);
        vm.add_devices(self.devices()?, &mut |id| names.print(id))?;
        Ok(names.finish()?)
    }

    /// Returns a spec with only the devices of the flags. All paths are absolute.
    fn devices(&self) -> Result<VmSpec, Failure> {
        let flags = DeviceFlags {
            disks: &self.disks,
            networks: &self.networks,
            shares: &self.shares,
            vhost_user: &self.vhost_user,
            pmem: &self.pmem,
            host_devices: &self.host_devices,
        };
        let mut spec = VmSpec::from_value(flags.lists().into_iter().collect())?;
        let directory = env::current_dir();
        let directory = directory
            .map_err(|error| host_failure("to determine the current directory", &error))?;
        spec.resolve_paths(&directory);
        // The path of a request contains the ID, so the errors of the VM process would be obscure.
        spec.check_device_ids()?;
        spec.absolute_descriptors()?;
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use kiln_error_codes::ErrorCode;

    use super::*;

    /// A program with only this command.
    #[derive(Debug, Parser)]
    struct Program {
        #[command(flatten)]
        add: Add,
    }

    #[test]
    fn the_error_without_a_device_lists_all_options() {
        let error = Program::try_parse_from(["add", "web"]).unwrap_err();
        let error = error.to_string();
        for option in [
            "--disk",
            "--net",
            "--share",
            "--vhost-user",
            "--pmem",
            "--host-device",
        ] {
            assert!(error.contains(option), "{option}: {error}");
        }
    }

    #[test]
    fn the_devices_have_absolute_paths() {
        let words = ["add", "web", "--disk=a", "--share=path=data,read_only=true"];
        let spec = Program::try_parse_from(words).unwrap().add.devices();
        let spec = spec.unwrap();
        let directory = env::current_dir().unwrap();
        assert_eq!(spec.disks[0].path, directory.join("a"));
        assert_eq!(spec.shares[0].path, directory.join("data"));
        assert!(spec.shares[0].read_only);
    }

    #[test]
    fn an_invalid_field_is_named() {
        for (disk, field) in [
            ("--disk=", "`disks[0].path`"),
            ("--disk=path=a,overlay=", "`disks[0].overlay`"),
            ("--disk=id=a b,path=a", "`disks[0].id`"),
            ("--disk=id=,path=a", "`disks[0].id`"),
        ] {
            let add = Program::try_parse_from(["add", "web", disk]).unwrap().add;
            let failure = add.devices().unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue);
            assert!(failure.detail.starts_with(field), "{}", failure.detail);
        }
    }
}
