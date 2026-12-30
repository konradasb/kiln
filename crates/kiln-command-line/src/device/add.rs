//! `kiln device add`: adds devices to a running VM.

use std::env;
use std::io::Write;

use clap::Args;
use kiln_spec::VmSpec;
use serde_json::{Value, json};

use crate::Error;
use crate::background::BackgroundVm;
use crate::disk_flag::disk_table;
use crate::failure::{Failure, host_failure};
use crate::field_flags::Fields;
use crate::network_flag::network_table;
use crate::printed_names::PrintedNames;

/// The arguments of `kiln device add`.
#[derive(Debug, Args)]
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
    #[arg(
        long = "disk",
        value_name = "PATH|FIELDS",
        required_unless_present_any = ["networks", "shares", "vhost_user", "pmem", "host_devices"]
    )]
    disks: Vec<Fields>,
    /// Add a network card: a tap device, or fields as in `kiln run --net`. Without a value, Kiln
    /// creates a network, which requires root. Can be repeated.
    #[arg(
        long = "net",
        value_name = "TAP|FIELDS",
        num_args = 0..=1,
        default_missing_value = "backend=automatic"
    )]
    networks: Vec<Fields>,
    /// Add a shared directory: a path, or fields as in `kiln run --share`. The guest mounts the
    /// directory with `mount -t virtiofs TAG /mnt`. Can be repeated.
    #[arg(long = "share", value_name = "PATH|FIELDS")]
    shares: Vec<Fields>,
    /// Add a device that another process implements: fields as in `kiln run --vhost-user`, such as
    /// `type=block,socket=disk.sock`. The spec of the VM must also have `memory.shared = true`. Can
    /// be repeated.
    #[arg(long = "vhost-user", value_name = "FIELDS")]
    vhost_user: Vec<Fields>,
    /// Add an image that the guest accesses as persistent memory: a path, or fields as in `kiln run
    /// --pmem`. Can be repeated.
    #[arg(long = "pmem", value_name = "PATH|FIELDS")]
    pmem: Vec<Fields>,
    /// Add a PCI device of the host, which must be bound to `vfio-pci`: its address, or fields as
    /// in `kiln run --host-device`. Can be repeated.
    #[arg(long = "host-device", value_name = "ADDRESS|FIELDS")]
    host_devices: Vec<Fields>,
}

impl Add {
    /// Adds the devices one after the other, and prints the ID of each.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = BackgroundVm::named(&self.name)?;
        let mut spec = self.devices()?;
        name_new_devices(&mut spec, &vm.vm()?.spec);
        let mut names = PrintedNames::new(output);
        for disk in spec.disks {
            let id = disk.id.clone().unwrap_or_default();
            vm.add_disk(disk)?;
            names.print(&id);
        }
        for card in spec.networks {
            let id = card.id.clone().unwrap_or_default();
            vm.add_network(card)?;
            names.print(&id);
        }
        for share in spec.shares {
            let tag = share.tag.clone().unwrap_or_default();
            vm.add_share(share)?;
            names.print(&tag);
        }
        for device in spec.vhost_user {
            let id = device.id.clone().unwrap_or_default();
            vm.add_vhost_user(device)?;
            names.print(&id);
        }
        for device in spec.pmem {
            let id = device.id.clone().unwrap_or_default();
            vm.add_pmem(device)?;
            names.print(&id);
        }
        for device in spec.host_devices {
            let id = device.id.clone().unwrap_or_default();
            vm.add_host_device(device)?;
            names.print(&id);
        }
        Ok(names.finish()?)
    }

    /// Returns a spec with only the devices of the flags. All paths are absolute.
    fn devices(&self) -> Result<VmSpec, Failure> {
        let disks: Vec<Value> = self.disks.iter().map(disk_table).collect();
        let networks: Vec<Value> = self.networks.iter().map(network_table).collect();
        let shares = self.shares.iter().map(|share| share.to_table("path"));
        let shares: Vec<Value> = shares.collect();
        let vhost_user = self.vhost_user.iter();
        let vhost_user: Vec<Value> = vhost_user.map(|device| device.to_table("socket")).collect();
        let pmem = self.pmem.iter().map(|device| device.to_table("path"));
        let pmem: Vec<Value> = pmem.collect();
        let host_devices = self.host_devices.iter();
        let host_devices: Vec<Value> = host_devices
            .map(|device| device.to_table("address"))
            .collect();
        let mut spec = VmSpec::from_value(json!({
            "disks": disks,
            "networks": networks,
            "shares": shares,
            "vhost_user": vhost_user,
            "pmem": pmem,
            "host_devices": host_devices,
        }))?;
        let directory = env::current_dir();
        let directory = directory
            .map_err(|error| host_failure("to determine the current directory", &error))?;
        spec.resolve_paths(&directory);
        Ok(spec)
    }
}

/// Assigns the first free ID, such as `disk1`, to each new device without one. `existing` is the
/// spec of the VM.
fn name_new_devices(new: &mut VmSpec, existing: &VmSpec) {
    let ids = |spec: &VmSpec| {
        let disks = spec.disks.iter().filter_map(|disk| disk.id.clone());
        let networks = spec.networks.iter().filter_map(|card| card.id.clone());
        let hosts = spec.host_devices.iter();
        let hosts = hosts.filter_map(|device| device.id.clone());
        let shares = spec.shares.iter().filter_map(|share| share.tag.clone());
        let vhost_user = spec.vhost_user.iter();
        let vhost_user = vhost_user.filter_map(|device| device.id.clone());
        let pmem = spec.pmem.iter().filter_map(|device| device.id.clone());
        let named = disks.chain(networks).chain(shares).chain(vhost_user);
        named.chain(pmem).chain(hosts).collect::<Vec<_>>()
    };
    let mut used = [ids(existing), ids(new)].concat();
    let mut free = |prefix: &str| {
        let mut candidates = (0_u32..).map(|number| format!("{prefix}{number}"));
        let id = candidates.find(|candidate| !used.contains(candidate));
        used.extend(id.clone());
        id
    };
    for disk in new.disks.iter_mut().filter(|disk| disk.id.is_none()) {
        disk.id = free("disk");
    }
    for card in new.networks.iter_mut().filter(|card| card.id.is_none()) {
        card.id = free("net");
    }
    for share in new.shares.iter_mut().filter(|share| share.tag.is_none()) {
        share.tag = free("share");
    }
    let devices = new.vhost_user.iter_mut();
    for device in devices.filter(|device| device.id.is_none()) {
        device.id = free("vhost");
    }
    for device in new.pmem.iter_mut().filter(|device| device.id.is_none()) {
        device.id = free("pmem");
    }
    let devices = new.host_devices.iter_mut();
    for device in devices.filter(|device| device.id.is_none()) {
        device.id = free("host");
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    /// A program with only this command.
    #[derive(Debug, Parser)]
    struct Program {
        #[command(flatten)]
        add: Add,
    }

    #[test]
    fn new_devices_get_free_ids() {
        let words = [
            "add",
            "web",
            "--disk=/a",
            "--disk=id=disk2,path=/b",
            "--disk=/c",
            "--net=tap1",
            "--share=/src",
            "--share=path=/data,read_only=true",
            "--vhost-user=type=block,socket=/disk.sock",
            "--pmem=/tools.ext4",
            "--host-device=01:00.0",
        ];
        let program = Program::try_parse_from(words).unwrap();
        let mut new = program.add.devices().unwrap();
        let existing = json!({
            "disks": [{ "id": "disk0", "path": "/" }],
            "shares": [{ "tag": "share0", "path": "/" }],
            "pmem": [{ "id": "pmem0", "path": "/" }],
        });
        name_new_devices(&mut new, &VmSpec::from_value(existing).unwrap());
        let disks: Vec<_> = new.disks.iter().map(|disk| disk.id.as_deref()).collect();
        assert_eq!(disks, [Some("disk1"), Some("disk2"), Some("disk3")]);
        assert_eq!(new.networks[0].id.as_deref(), Some("net0"));
        let shares: Vec<_> = new
            .shares
            .iter()
            .map(|share| share.tag.as_deref())
            .collect();
        assert_eq!(shares, [Some("share1"), Some("share2")]);
        assert!(new.shares[1].read_only);
        assert_eq!(new.vhost_user[0].id.as_deref(), Some("vhost0"));
        assert_eq!(new.pmem[0].id.as_deref(), Some("pmem1"));
        assert_eq!(new.host_devices[0].id.as_deref(), Some("host0"));
    }

    #[test]
    fn a_command_without_a_device_is_refused() {
        Program::try_parse_from(["add", "web"]).unwrap_err();
    }
}
