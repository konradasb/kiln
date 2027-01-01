//! The flags for the host resources of a restored or migrated VM.

use std::env;

use clap::Args;
use kiln_spec::SpecOverrides;
use serde_json::{Map, Value};

use crate::disk_flag::DISK_LISTS;
use crate::failure::{Failure, host_failure};
use crate::field_flags::{Field, Fields, NoField, child, put, split_lists};
use crate::network_flag::NETWORK_LISTS;

/// The host resources of a restored or migrated VM that differ from those of the original.
#[derive(Debug, Default, Args)]
pub(crate) struct OverrideFlags {
    /// Name of the new VM [default: the original name].
    #[arg(long)]
    name: Option<String>,
    /// New path of a disk, by its ID: `disk0=copy.img`. Can be repeated.
    #[arg(long = "disk", value_name = "ID=PATH", value_parser = parse_device)]
    disks: Vec<Device>,
    /// New host side of a network card, by its ID: a tap device as in `net0=tap7`, or fields such
    /// as `net0=backend=automatic`, `net0=ports=8081:80` or `net0=reach=internet`. Can be repeated.
    #[arg(long = "net", value_name = "ID=TAP|FIELDS", value_parser = parse_device)]
    networks: Vec<Device>,
    /// New path of a shared host directory, by its tag: `share0=/srv/data`. Can be repeated.
    #[arg(long = "share", value_name = "TAG=PATH", value_parser = parse_device)]
    shares: Vec<Device>,
    /// New Unix socket of a vhost-user device, by its ID: `vhost0=/run/disk.sock`. Can be repeated.
    #[arg(long = "vhost-user", value_name = "ID=SOCKET", value_parser = parse_device)]
    vhost_user: Vec<Device>,
    /// New path of the image of a pmem device, by its ID: `pmem0=/images/tools.ext4`. Can be
    /// repeated.
    #[arg(long, value_name = "ID=PATH", value_parser = parse_device)]
    pmem: Vec<Device>,
    /// New path of the vsock device's Unix socket on the host, or fields such as `socket=vm.sock`.
    #[arg(long, value_name = "PATH|FIELDS")]
    vsock: Option<Fields>,
    /// New destination of the serial console: terminal, none, or fields such as
    /// `output=file,path=console.log`.
    #[arg(long, value_name = "OUTPUT|FIELDS")]
    serial: Option<Fields>,
    /// Set another field that the guest cannot see, such as `lifecycle.on_reboot=restart`. Can be
    /// repeated.
    #[arg(long = "set", value_name = "FIELD=VALUE")]
    settings: Vec<Field>,
}

/// A device and its new host resource.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Device {
    /// The ID of the device.
    id: String,
    /// The new resource.
    fields: Fields,
}

/// Parses a device, such as `disk0=copy.img`. A dot in the ID does not separate fields.
fn parse_device(text: &str) -> Result<Device, NoField> {
    let (id, fields) = text
        .split_once('=')
        .ok_or_else(|| NoField(text.to_owned()))?;
    Ok(Device {
        id: id.to_owned(),
        fields: fields.parse()?,
    })
}

impl OverrideFlags {
    /// Returns the overrides, with absolute paths.
    pub(crate) fn overrides(&self) -> Result<SpecOverrides, Failure> {
        let mut overrides = SpecOverrides::from_value(self.document())?;
        let directory = env::current_dir();
        let directory = directory
            .map_err(|error| host_failure("to determine the current directory", &error))?;
        overrides.resolve_paths(&directory);
        overrides.require_absolute_paths()?;
        Ok(overrides)
    }

    /// Returns the document for the flags.
    fn document(&self) -> Value {
        let mut document = Value::Object(Map::new());
        if let Some(name) = &self.name {
            put(&mut document, &["name"], name.as_str().into());
        }
        for (table, main, devices) in [
            ("disks", "path", &self.disks),
            ("networks", "tap", &self.networks),
            ("shares", "path", &self.shares),
            ("vhost_user", "socket", &self.vhost_user),
            ("pmem", "path", &self.pmem),
        ] {
            for Device { id, fields } in devices {
                let device = child(child(&mut document, table), id);
                fields.put_into(device, main);
                match table {
                    "disks" => split_lists(device, DISK_LISTS),
                    "networks" => split_lists(device, NETWORK_LISTS),
                    _ => {}
                }
            }
        }
        for (table, main, fields) in [
            ("vsock", "socket", &self.vsock),
            ("serial", "output", &self.serial),
        ] {
            if let Some(fields) = fields {
                fields.put_into(child(&mut document, table), main);
            }
        }
        for Field { path, value } in &self.settings {
            put(&mut document, path, value.clone());
        }
        document
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use kiln_error_codes::ErrorCode;
    use serde_json::json;

    use super::*;

    /// A program with only these flags.
    #[derive(Debug, Parser)]
    struct Program {
        #[command(flatten)]
        flags: OverrideFlags,
    }

    fn overrides(flags: &[&str]) -> Result<Value, Failure> {
        let program = Program::try_parse_from([&["kiln"], flags].concat()).unwrap();
        let overrides = program.flags.overrides()?;
        Ok(serde_json::to_value(overrides).unwrap())
    }

    #[test]
    fn flags_set_the_fields_of_the_overrides() {
        let actual = overrides(&[
            "--name=web2",
            "--disk=disk0=/copy.img",
            "--disk=data.1=path=/data=1.img",
            "--net=net0=tap7",
            "--net=net1=backend=automatic",
            "--net=net2=ports=8081:80+udp:53:53,reach=dns",
            "--share=share0=/srv",
            "--vhost-user=vhost0=/disk.sock",
            "--pmem=pmem0=/tools.ext4",
            "--vsock=/web.vsock",
            "--serial=output=file,path=/web.log",
            "--set=lifecycle.on_reboot=restart",
        ]);
        let expected = json!({
            "name": "web2",
            "disks": {
                "disk0": { "path": "/copy.img" },
                "data.1": { "path": "/data=1.img" },
            },
            "networks": {
                "net0": { "tap": "tap7" },
                "net1": { "backend": "automatic" },
                // The type of the network does not change.
                "net2": { "ports": ["8081:80", "udp:53:53"], "reach": ["dns"] },
            },
            "shares": { "share0": { "path": "/srv" } },
            "vhost_user": { "vhost0": { "socket": "/disk.sock" } },
            "pmem": { "pmem0": { "path": "/tools.ext4" } },
            "vsock": { "socket": "/web.vsock" },
            "serial": { "output": "file", "path": "/web.log" },
            "lifecycle": { "on_reboot": "restart" },
        });
        assert_eq!(actual.unwrap(), expected);
        assert_eq!(overrides(&[]).unwrap(), json!({}));
        let relative = overrides(&["--disk=a=b.img"]).unwrap();
        let path = relative["disks"]["a"]["path"].as_str().unwrap().to_owned();
        assert_eq!(
            path,
            env::current_dir().unwrap().join("b.img").to_str().unwrap()
        );
    }

    #[test]
    fn a_flag_for_a_guest_visible_field_is_refused() {
        for flag in ["--set=memory.size=1GiB", "--net=net0=mac=06:00:00:00:00:01"] {
            let failure = overrides(&[flag]).unwrap_err();
            assert_eq!(failure.code, ErrorCode::UnknownField, "{failure}");
        }
        Program::try_parse_from(["kiln", "--disk=copy.img"]).unwrap_err();
    }

    #[test]
    fn an_empty_path_is_refused() {
        let failure = overrides(&["--disk=disk0="]).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert_eq!(failure.detail, "`disks.disk0.path`: the path is empty");
    }
}
