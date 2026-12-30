//! The requests to the kernel for tap devices.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::ptr;

use kiln_ioctl::{ioctl_with_mut_ref, ioctl_with_ref, ioctl_with_val};
use libc::{c_int, c_uint, c_ulong};

use super::flags::{
    IFF_ATTACH_QUEUE, IFF_DETACH_QUEUE, IFF_MULTI_QUEUE, IFF_NO_PI, IFF_TAP, IFF_TUN_EXCL,
    IFF_VNET_HDR,
};

/// The size in bytes of the virtio header in front of each frame.
const HEADER_SIZE: c_int = 12;

/// The size of an interface name in bytes, including the terminating zero.
pub(super) const NAME_SIZE: usize = 16;

/// The flags of each device: Ethernet frames, without the header of the tap driver, but with a
/// virtio header.
const REQUIRED_FLAGS: c_int = IFF_TAP | IFF_NO_PI | IFF_VNET_HDR;

/// `TUNSETIFF`: attaches an open file to a device. The type of ioctl request numbers differs
/// between C libraries, so the numbers are defined here.
const ATTACH: c_ulong = 0x4004_54ca;

/// `TUNSETOFFLOAD`: sets the offloads that the process accepts for the frames it reads.
const SET_OFFLOADS: c_ulong = 0x4004_54d0;

/// `TUNSETVNETHDRSZ`: sets the size of the virtio header in front of each frame.
const SET_HEADER_SIZE: c_ulong = 0x4004_54d8;

/// `TUNGETIFF`: reads the name and the flags of the device that a file is attached to.
const GET_DEVICE: c_ulong = 0x8004_54d2;

/// `SIOCGIFINDEX`: reads the number of a network interface.
const GET_INDEX: c_ulong = 0x8933;

/// `SIOCGIFMTU`: reads the MTU of a network interface.
const GET_MTU: c_ulong = 0x8921;

/// `SIOCGIFHWADDR`: reads the MAC address of a network interface.
const GET_MAC_ADDRESS: c_ulong = 0x8927;

/// `TUNSETQUEUE`: attaches a queue to its device again, or detaches it.
const SET_QUEUE: c_ulong = 0x4004_54d9;

/// `SIOCETHTOOL`: a request about the hardware of a network interface.
const ETHTOOL: c_ulong = 0x8946;

/// `ETHTOOL_GCHANNELS`: reads the number of queues. Requires no privileges.
const GET_CHANNELS: u32 = 0x3c;

/// `ETHTOOL_GLINK`: reads whether a network interface has a link. Requires no privileges.
const GET_LINK: u32 = 0xa;

/// The maximum number of queues that the kernel reports for each tap device with `multi_queue`.
const MAX_TAP_QUEUES: u32 = 256;

/// `struct ifreq` for requests that use the interface flags.
#[repr(C)]
struct InterfaceRequest {
    /// The interface name, padded with zeros.
    name: [u8; NAME_SIZE],
    /// The interface flags.
    flags: u16,
    /// Padding to the size of `struct ifreq`.
    _unused: [u8; 22],
}

/// `struct ifreq` for requests that use the MTU.
#[repr(C)]
struct MtuRequest {
    /// The interface name, padded with zeros.
    name: [u8; NAME_SIZE],
    /// The MTU in bytes.
    mtu: c_int,
    /// Padding to the size of `struct ifreq`.
    _unused: [u8; 20],
}

/// `struct ifreq` for requests that use the MAC address.
#[repr(C)]
struct MacAddressRequest {
    /// The interface name, padded with zeros.
    name: [u8; NAME_SIZE],
    /// The type of the interface.
    _interface_type: u16,
    /// The MAC address.
    mac_address: [u8; 6],
    /// Padding to the size of `struct ifreq`.
    _unused: [u8; 16],
}

/// `struct ifreq` for `SIOCETHTOOL`, with a response of the type `Response`.
#[repr(C)]
struct EthtoolRequest<Response> {
    /// The interface name, padded with zeros.
    name: [u8; NAME_SIZE],
    /// The destination of the response.
    response: *mut Response,
    /// Padding to the size of `struct ifreq`.
    _unused: [u8; 16],
}

/// `struct ethtool_channels`: the numbers of queues of a network interface.
#[derive(Debug, Default)]
#[repr(C)]
struct Channels {
    /// The request, `ETHTOOL_GCHANNELS`.
    command: u32,
    /// The maximum numbers of receive queues, transmit queues and other queues.
    _separate_limits: [u32; 3],
    /// The maximum number of combined queues.
    combined_limit: u32,
    /// The numbers of receive queues, transmit queues and other queues.
    _separate_counts: [u32; 3],
    /// The number of combined queues.
    combined_count: u32,
}

/// `struct ethtool_value`: a request with a single value as its response.
#[derive(Debug, Default)]
#[repr(C)]
struct SingleValue {
    /// The request, such as `ETHTOOL_GLINK`.
    command: u32,
    /// The response.
    value: u32,
}

/// The queues of an existing network interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum InterfaceQueues {
    /// A tap device with `multi_queue`, to which this number of queues is attached.
    Several {
        /// The number of attached queues, of all processes.
        attached: u32,
    },
    /// Any other interface.
    Other,
    /// The kernel does not report the queues of this interface. Before Linux 6.10, it does so for
    /// no tap device.
    Unknown,
}

/// Whether a queue takes part in the traffic of its device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum QueueState {
    /// The host sends frames to the queue.
    Attached,
    /// The host sends no frames to the queue.
    Detached,
}

/// The way in which a file is attached to a device.
#[derive(Clone, Copy, Debug)]
pub(super) struct Attachment {
    /// Whether the device must not exist yet.
    pub(super) is_new: bool,
    /// Whether the device has several queues.
    pub(super) has_several_queues: bool,
}

/// Returns a name in the form that the kernel expects, or `None` if the name is not valid. `%` is
/// not allowed, because the kernel would replace `%d` with a number.
pub(super) fn name_bytes(name: &str) -> Option<[u8; NAME_SIZE]> {
    let is_allowed = |byte: u8| byte.is_ascii_graphic() && !b"/:%".contains(&byte);
    let is_valid = !name.is_empty()
        && name.len() < NAME_SIZE
        && !matches!(name, "." | "..")
        && name.bytes().all(is_allowed);
    let mut bytes = [0; NAME_SIZE];
    bytes
        .get_mut(..name.len())?
        .copy_from_slice(name.as_bytes());
    is_valid.then_some(bytes)
}

/// Attaches the file to a tap device whose frames have a virtio header.
pub(super) fn attach(file: &File, name: [u8; NAME_SIZE], attachment: Attachment) -> io::Result<()> {
    let mut flags = REQUIRED_FLAGS;
    if attachment.is_new {
        // Without this flag, the kernel would open an existing device of this name.
        flags |= IFF_TUN_EXCL;
    }
    if attachment.has_several_queues {
        flags |= IFF_MULTI_QUEUE;
    }
    attach_with(file, name, flags)
}

/// Attaches the file to a device with these flags (`IFF_*`).
pub(super) fn attach_with(file: &File, name: [u8; NAME_SIZE], flags: c_int) -> io::Result<()> {
    let mut interface = InterfaceRequest {
        name,
        flags: u16::try_from(flags).map_err(io::Error::other)?,
        _unused: [0; 22],
    };
    // SAFETY: The file is open. The ioctl reads and writes a `struct ifreq`, and `InterfaceRequest`
    // has the same size and layout.
    unsafe { ioctl_with_mut_ref(file, ATTACH, &mut interface) }.map(drop)
}

/// Attaches a queue of a device with several queues, or detaches it.
///
/// Fails with [`io::ErrorKind::InvalidInput`] if the queue already has this state.
pub(super) fn set_queue(file: impl AsFd, state: QueueState) -> io::Result<()> {
    let flags = u16::try_from(match state {
        QueueState::Attached => IFF_ATTACH_QUEUE,
        QueueState::Detached => IFF_DETACH_QUEUE,
    });
    let interface = InterfaceRequest {
        name: [0; NAME_SIZE],
        flags: flags.map_err(io::Error::other)?,
        _unused: [0; 22],
    };
    // SAFETY: The file is open. The ioctl reads a `struct ifreq`, and `InterfaceRequest` has the
    // same size and layout.
    let result = unsafe { ioctl_with_ref(&file.as_fd(), SET_QUEUE, &interface) };
    result.map(drop)
}

/// Returns the queues of a network interface. The kernel accepts any socket for this request.
pub(super) fn read_queues(any_socket: &OwnedFd, name: [u8; NAME_SIZE]) -> InterfaceQueues {
    let mut channels = Channels {
        command: GET_CHANNELS,
        ..Channels::default()
    };
    let mut request = EthtoolRequest {
        name,
        response: ptr::from_mut(&mut channels),
        _unused: [0; 16],
    };
    // SAFETY: The socket is open. The ioctl reads a `struct ifreq`, and `EthtoolRequest` has the
    // same size and layout. It writes a `struct ethtool_channels` to `channels`, which has the
    // layout of `Channels`, and which no other reference uses during the call.
    let result = unsafe { ioctl_with_mut_ref(any_socket, ETHTOOL, &mut request) };
    match result {
        Ok(_) if channels.combined_limit == MAX_TAP_QUEUES => InterfaceQueues::Several {
            attached: channels.combined_count,
        },
        Err(error) if error.raw_os_error() == Some(libc::EOPNOTSUPP) => InterfaceQueues::Unknown,
        _ => InterfaceQueues::Other,
    }
}

/// Returns whether a network interface has a link. A tap device has one while it is up and a file
/// is attached to it. Returns `false` if the link is unknown. The kernel accepts any socket for
/// this request.
pub(super) fn has_link(any_socket: &OwnedFd, name: [u8; NAME_SIZE]) -> bool {
    let mut link = SingleValue {
        command: GET_LINK,
        ..SingleValue::default()
    };
    let mut request = EthtoolRequest {
        name,
        response: ptr::from_mut(&mut link),
        _unused: [0; 16],
    };
    // SAFETY: The socket is open. The ioctl reads a `struct ifreq`, and `EthtoolRequest` has the
    // same size and layout. It writes a `struct ethtool_value` to `link`, which has the layout of
    // `SingleValue`, and which no other reference uses during the call.
    let result = unsafe { ioctl_with_mut_ref(any_socket, ETHTOOL, &mut request) };
    result.is_ok() && link.value != 0
}

/// Returns the name of the device that a file is attached to, and whether its frames have the
/// expected format.
pub(super) fn read_device(file: &File) -> io::Result<([u8; NAME_SIZE], bool)> {
    let mut interface = InterfaceRequest {
        name: [0; NAME_SIZE],
        flags: 0,
        _unused: [0; 22],
    };
    // SAFETY: The file is open. The ioctl writes a `struct ifreq`, and `InterfaceRequest` has the
    // same size and layout.
    let result = unsafe { ioctl_with_mut_ref(file, GET_DEVICE, &mut interface) };
    result?;
    let needed = u16::try_from(REQUIRED_FLAGS).map_err(io::Error::other)?;
    Ok((interface.name, interface.flags & needed == needed))
}

/// Returns whether a network interface exists. The kernel accepts any socket for this request.
pub(super) fn exists(any_socket: &OwnedFd, name: [u8; NAME_SIZE]) -> bool {
    // The kernel writes the number of the interface in place of the flags.
    let mut interface = InterfaceRequest {
        name,
        flags: 0,
        _unused: [0; 22],
    };
    // SAFETY: The socket is open. The ioctl reads and writes a `struct ifreq`, and
    // `InterfaceRequest` has the same size and layout.
    unsafe { ioctl_with_mut_ref(any_socket, GET_INDEX, &mut interface) }.is_ok()
}

/// Returns the MTU of a network interface in bytes. The kernel accepts any socket for this request.
pub(super) fn read_mtu(any_socket: &OwnedFd, name: [u8; NAME_SIZE]) -> io::Result<u16> {
    let mut request = MtuRequest {
        name,
        mtu: 0,
        _unused: [0; 20],
    };
    // SAFETY: The socket is open. The ioctl reads and writes a `struct ifreq`, and `MtuRequest` has
    // the same size and layout.
    let result = unsafe { ioctl_with_mut_ref(any_socket, GET_MTU, &mut request) };
    result?;
    u16::try_from(request.mtu).map_err(io::Error::other)
}

/// Returns the MAC address of a network interface. The kernel accepts the file of a tap device, for
/// which it ignores the name, and any socket.
pub(super) fn read_mac_address(file: impl AsFd, name: [u8; NAME_SIZE]) -> io::Result<[u8; 6]> {
    let mut request = MacAddressRequest {
        name,
        _interface_type: 0,
        mac_address: [0; 6],
        _unused: [0; 16],
    };
    // SAFETY: The file is open. The ioctl reads and writes a `struct ifreq`, and
    // `MacAddressRequest` has the same size and layout.
    let result = unsafe { ioctl_with_mut_ref(&file.as_fd(), GET_MAC_ADDRESS, &mut request) };
    result?;
    Ok(request.mac_address)
}

/// Sets the size of the header in front of each frame to that of the virtio header.
pub(super) fn set_header_size(file: &File) -> io::Result<()> {
    // SAFETY: The file is open, and the ioctl reads a `c_int`.
    let result = unsafe { ioctl_with_ref(file, SET_HEADER_SIZE, &HEADER_SIZE) };
    result.map(drop)
}

/// Sets the offloads (`TUN_F_*`) of a device.
pub(super) fn set_offloads(file: &File, flags: c_uint) -> io::Result<()> {
    // SAFETY: The file is open, and the ioctl takes an integer.
    let result = unsafe { ioctl_with_val(file, SET_OFFLOADS, c_ulong::from(flags)) };
    result.map(drop)
}

/// Sets the MTU of a network interface in bytes. The kernel accepts any socket for this request.
#[cfg(test)]
#[cfg(target_os = "linux")]
pub(super) fn set_mtu(any_socket: &OwnedFd, name: [u8; NAME_SIZE], mtu: u16) -> io::Result<()> {
    /// `SIOCSIFMTU`: sets the MTU of a network interface.
    const SET_MTU: c_ulong = 0x8922;
    let request = MtuRequest {
        name,
        mtu: mtu.into(),
        _unused: [0; 20],
    };
    // SAFETY: The socket is open. The ioctl reads a `struct ifreq`, and `MtuRequest` has the same
    // size and layout.
    let result = unsafe { ioctl_with_ref(any_socket, SET_MTU, &request) };
    result.map(drop)
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_as_long_as_the_kernel_thinks() {
        assert_eq!(size_of::<InterfaceRequest>(), size_of::<libc::ifreq>());
        assert_eq!(size_of::<MtuRequest>(), size_of::<libc::ifreq>());
        assert_eq!(size_of::<MacAddressRequest>(), size_of::<libc::ifreq>());
        assert_eq!(
            size_of::<EthtoolRequest<Channels>>(),
            size_of::<libc::ifreq>()
        );
        assert_eq!(size_of::<Channels>(), 36);
        assert_eq!(size_of::<SingleValue>(), 8);
    }
}
