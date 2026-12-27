//! The host name, the files in `/etc` that depend on the VM, and the kernel parameters that
//! containers have.
//!
//! A container runtime mounts its own versions of these files above those of the image. Here, the
//! agent writes them to the root file system at each boot. The image itself does not change, because
//! the VM has an overlay.

use std::fs::{self, Permissions};
use std::io::{self, ErrorKind};
use std::net::Ipv4Addr;
use std::os::unix::fs::PermissionsExt;

use kiln_agent_protocol::GuestConfiguration;
use rustix::system::sethostname;

use super::explain;

/// The address for the host name in a guest without a network, as in Debian.
const OWN_ADDRESS: Ipv4Addr = Ipv4Addr::new(127, 0, 1, 1);

/// The kernel parameters that Docker sets too. Programs of all users can use low ports and send
/// ICMP echo requests.
const PARAMETERS: [(&str, &str); 2] = [
    ("/proc/sys/net/ipv4/ip_unprivileged_port_start", "0"),
    ("/proc/sys/net/ipv4/ping_group_range", "0 2147483647"),
];

/// Sets the host name, and writes the files.
pub(super) fn write(configuration: &GuestConfiguration) -> io::Result<()> {
    let name = &configuration.host_name;
    sethostname(name.as_bytes()).map_err(|error| explain("set the host name", error))?;
    let network = configuration.network.as_ref();
    let address = network.map_or(OWN_ADDRESS, |network| network.address);
    replace("/etc/hostname", &format!("{name}\n"))?;
    replace("/etc/hosts", &hosts(name, address))?;
    if let Some(network) = network {
        let servers = format!("nameserver {}\n", network.gateway);
        replace("/etc/resolv.conf", &servers)?;
    }
    for (path, value) in PARAMETERS {
        // A kernel without the parameter has the ordinary restrictions.
        let _ = fs::write(path, value);
    }
    Ok(())
}

/// Returns the content of `/etc/hosts`.
fn hosts(name: &str, address: Ipv4Addr) -> String {
    format!("127.0.0.1\tlocalhost\n::1\tlocalhost ip6-localhost ip6-loopback\n{address}\t{name}\n")
}

/// Replaces a file. In many images, `/etc/resolv.conf` is a link to a file of a service that does
/// not run, so the link itself is replaced.
fn replace(path: &str, content: &str) -> io::Result<()> {
    let removed = match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let written = removed
        .and_then(|()| fs::write(path, content))
        .and_then(|()| fs::set_permissions(path, Permissions::from_mode(0o644)));
    match written {
        // The user has chosen a root disk without an overlay.
        Err(error) if error.kind() == ErrorKind::ReadOnlyFilesystem => Ok(()),
        result => result.map_err(|error| explain(&format!("write {path}"), error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_name_has_an_address() {
        let hosts = hosts("web", OWN_ADDRESS);
        assert!(hosts.ends_with("\n127.0.1.1\tweb\n"));
        assert!(hosts.starts_with("127.0.0.1\tlocalhost\n"));
    }

    #[test]
    fn a_link_is_replaced_and_not_followed() {
        let directory = std::env::temp_dir().join(format!("kiln-files-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let (target, link) = (directory.join("target"), directory.join("resolv.conf"));
        fs::write(&target, "old").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        replace(link.to_str().unwrap(), "new").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new");
        fs::remove_dir_all(&directory).unwrap();
    }
}
