//! The configuration of the network interfaces over rtnetlink.
//!
//! The kernel could configure the interface itself, with the parameter `ip=`. It would wait for the
//! card at each boot, and would need the option `CONFIG_IP_PNP`.

use std::fs;
use std::io;
use std::os::fd::OwnedFd;

use kiln_agent_protocol::NetworkConfiguration;
use rustix::io::Errno;
use rustix::net::{
    AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, recv, send, socket_with,
};

use super::explain;

/// The directory of all network interfaces.
const INTERFACES: &str = "/sys/class/net";

/// The loopback interface.
const LOOPBACK: &str = "lo";

/// The message type for an error, or for an acknowledgement (`NLMSG_ERROR`).
const ERROR: u16 = 2;

/// The flags of a request that expects an acknowledgement (`NLM_F_REQUEST | NLM_F_ACK`).
const REQUEST: u16 = 1 | 4;

/// The additional flags of a request for a new object (`NLM_F_REPLACE | NLM_F_CREATE`).
const NEW: u16 = 0x100 | 0x400;

/// The type of a change of an interface (`RTM_NEWLINK`).
const NEW_LINK: u16 = 16;

/// The type of a new address (`RTM_NEWADDR`).
const NEW_ADDRESS: u16 = 20;

/// The type of a new route (`RTM_NEWROUTE`).
const NEW_ROUTE: u16 = 24;

/// The flag of an active interface (`IFF_UP`).
const UP: u32 = 1;

/// The address family of IPv4 (`AF_INET`).
const IPV4: u8 = 2;

/// The size of the header of a message, in bytes.
const HEADER_SIZE: usize = 16;

/// Activates the loopback interface, and configures the interface of the network, if there is one.
pub(super) fn configure(network: Option<&NetworkConfiguration>) -> io::Result<()> {
    let socket = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        None,
    )?;
    let loopback = index_of(LOOPBACK)?;
    request(&socket, &activation(loopback))
        .map_err(|error| explain("activate the loopback interface", error))?;
    let Some(network) = network else {
        return Ok(());
    };
    let interface = &network.interface;
    let index = index_of(interface).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "the kernel has not found the network interface {interface}. It must contain the \
                 driver for virtio network cards (CONFIG_VIRTIO_NET)"
            ),
        )
    })?;
    [
        activation(index),
        address(index, network),
        default_route(index, network),
    ]
    .iter()
    .try_for_each(|message| request(&socket, message))
    .map_err(|error| {
        explain(
            &format!("configure the network interface {interface}"),
            error,
        )
    })
}

/// Returns the index of an interface.
fn index_of(interface: &str) -> io::Result<u32> {
    let index = fs::read_to_string(format!("{INTERFACES}/{interface}/ifindex"))?;
    index.trim().parse().map_err(io::Error::other)
}

/// Returns the message that activates an interface.
fn activation(index: u32) -> Vec<u8> {
    // `struct ifinfomsg`: family, padding, device type, index, flags, mask of changed flags.
    let mut body = vec![0; 4];
    for field in [index, UP, UP] {
        body.extend(field.to_ne_bytes());
    }
    message(NEW_LINK, REQUEST, &body)
}

/// Returns the message that adds the address of the network to an interface.
fn address(index: u32, network: &NetworkConfiguration) -> Vec<u8> {
    // `struct ifaddrmsg`: family, prefix, flags, scope (global), index.
    let mut body = vec![IPV4, network.prefix, 0, 0];
    body.extend(index.to_ne_bytes());
    // `IFA_ADDRESS` and `IFA_LOCAL`, which differ only for point-to-point interfaces.
    for kind in [1, 2] {
        body.extend(attribute(kind, network.address.octets()));
    }
    message(NEW_ADDRESS, REQUEST | NEW, &body)
}

/// Returns the message that adds the default route through the gateway.
fn default_route(index: u32, network: &NetworkConfiguration) -> Vec<u8> {
    // `struct rtmsg`: family, prefixes of the destination and the source, type of service, table
    // (main), origin (boot), scope (universe), type (unicast), flags.
    let mut body = vec![IPV4, 0, 0, 0, 254, 3, 0, 1, 0, 0, 0, 0];
    // `RTA_OIF` and `RTA_GATEWAY`.
    body.extend(attribute(4, index.to_ne_bytes()));
    body.extend(attribute(5, network.gateway.octets()));
    message(NEW_ROUTE, REQUEST | NEW, &body)
}

/// Returns an attribute with a value of 4 bytes.
fn attribute(kind: u16, value: [u8; 4]) -> Vec<u8> {
    let mut attribute = Vec::from(8_u16.to_ne_bytes());
    attribute.extend(kind.to_ne_bytes());
    attribute.extend(value);
    attribute
}

/// Returns a message with its header.
fn message(kind: u16, flags: u16, body: &[u8]) -> Vec<u8> {
    let size = HEADER_SIZE.saturating_add(body.len());
    // The messages of this module have less than 100 bytes.
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    let mut message = Vec::from(size.to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(flags.to_ne_bytes());
    // The sequence number, and the ID of the sender, which the kernel sets.
    message.extend([0; 8]);
    message.extend(body);
    message
}

/// Sends a request, and waits for the result.
fn request(socket: &OwnedFd, message: &[u8]) -> io::Result<()> {
    send(socket, message, SendFlags::empty())?;
    let mut answer = [0; 512];
    let (_, size) = recv(socket, &mut answer, RecvFlags::empty())?;
    result_of(answer.get(..size).unwrap_or_default())
}

/// Returns the result in an answer of the kernel.
fn result_of(answer: &[u8]) -> io::Result<()> {
    let kind = answer.get(4..6);
    let code = answer.get(HEADER_SIZE..).and_then(<[u8]>::first_chunk);
    match code.map(|code| i32::from_ne_bytes(*code)) {
        Some(0) if kind == Some(&ERROR.to_ne_bytes()) => Ok(()),
        Some(code) if kind == Some(&ERROR.to_ne_bytes()) => {
            Err(Errno::from_raw_os_error(code.saturating_neg()).into())
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    /// Returns an answer with this result.
    fn answer(kind: u16, code: i32) -> Vec<u8> {
        message(kind, 0, &code.to_ne_bytes())
    }

    #[test]
    fn a_message_contains_its_size() {
        let network = NetworkConfiguration {
            interface: "eth0".to_owned(),
            address: Ipv4Addr::new(198, 18, 0, 2),
            prefix: 30,
            gateway: Ipv4Addr::new(198, 18, 0, 1),
        };
        for (message, size) in [
            (activation(1), 32_u32),
            (address(2, &network), 40),
            (default_route(2, &network), 44),
        ] {
            assert_eq!(message.len(), usize::try_from(size).unwrap());
            assert_eq!(message[..4], size.to_ne_bytes());
        }
    }

    #[test]
    fn the_result_of_the_kernel_is_an_error_number() {
        result_of(&answer(ERROR, 0)).unwrap();
        let error = result_of(&answer(ERROR, -1)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        for wrong in [answer(NEW_LINK, 0), Vec::new()] {
            let error = result_of(&wrong).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn the_kernel_accepts_the_activation_of_an_interface() {
        // Only root can change an interface, so the kernel has at least parsed the message.
        match configure(None) {
            Ok(()) => {}
            Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}"),
        }
    }
}
