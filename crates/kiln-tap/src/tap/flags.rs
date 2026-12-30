//! The flags of `linux/if_tun.h`, which the C libraries of other systems do not define.

use libc::{c_int, c_uint};

/// `IFF_TAP`: the frames are those of Ethernet.
pub(super) const IFF_TAP: c_int = 0x2;

/// `IFF_MULTI_QUEUE`: the device can have several queues.
pub(super) const IFF_MULTI_QUEUE: c_int = 0x100;

/// `IFF_ATTACH_QUEUE`: attaches a queue again.
pub(super) const IFF_ATTACH_QUEUE: c_int = 0x200;

/// `IFF_DETACH_QUEUE`: detaches a queue.
pub(super) const IFF_DETACH_QUEUE: c_int = 0x400;

/// `IFF_NO_PI`: the frames have no header of the driver.
pub(super) const IFF_NO_PI: c_int = 0x1000;

/// `IFF_VNET_HDR`: the frames have a virtio header.
pub(super) const IFF_VNET_HDR: c_int = 0x4000;

/// `IFF_TUN_EXCL`: the device must not exist yet.
pub(super) const IFF_TUN_EXCL: c_int = 0x8000;

/// `TUN_F_CSUM`: the process accepts frames without a checksum.
pub const TUN_F_CSUM: c_uint = 0x01;

/// `TUN_F_TSO4`: the process accepts large TCP segments over IPv4.
pub const TUN_F_TSO4: c_uint = 0x02;

/// `TUN_F_TSO6`: the process accepts large TCP segments over IPv6.
pub const TUN_F_TSO6: c_uint = 0x04;

/// `TUN_F_TSO_ECN`: the large segments can contain congestion notifications.
pub const TUN_F_TSO_ECN: c_uint = 0x08;

/// `TUN_F_USO4`: the process accepts large UDP datagrams over IPv4.
pub(super) const TUN_F_USO4: c_uint = 0x20;

/// `TUN_F_USO6`: the process accepts large UDP datagrams over IPv6.
pub(super) const TUN_F_USO6: c_uint = 0x40;
