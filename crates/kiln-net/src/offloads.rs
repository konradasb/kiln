//! Checksum and segmentation offloads.
//!
//! With offloads, a frame can lack its checksum and can exceed the MTU. The virtio header of the
//! frame says which work remains to be done. The driver selects the offloads that it accepts for
//! received frames. The tap device is then configured with this selection, and the host does all
//! other work before it passes on a frame.

use kiln_tap::UDP_SEGMENTATION;
use libc::{TUN_F_CSUM, TUN_F_TSO_ECN, TUN_F_TSO4, TUN_F_TSO6, c_uint};

/// `VIRTIO_NET_F_CSUM`: the device accepts frames without a checksum.
const DEVICE_CHECKSUM: u64 = 1 << 0;
/// `VIRTIO_NET_F_GUEST_CSUM`: the driver accepts frames without a checksum.
const DRIVER_CHECKSUM: u64 = 1 << 1;
/// `VIRTIO_NET_F_GUEST_TSO4`: the driver accepts unsegmented TCP packets over IPv4.
const DRIVER_TCP4: u64 = 1 << 7;
/// `VIRTIO_NET_F_GUEST_TSO6`: the driver accepts unsegmented TCP packets over IPv6.
const DRIVER_TCP6: u64 = 1 << 8;
/// `VIRTIO_NET_F_GUEST_ECN`: the driver accepts unsegmented TCP packets with ECN.
const DRIVER_TCP_CONGESTION: u64 = 1 << 9;
/// `VIRTIO_NET_F_HOST_TSO4`: the device accepts unsegmented TCP packets over IPv4.
const DEVICE_TCP4: u64 = 1 << 11;
/// `VIRTIO_NET_F_HOST_TSO6`: the device accepts unsegmented TCP packets over IPv6.
const DEVICE_TCP6: u64 = 1 << 12;
/// `VIRTIO_NET_F_HOST_ECN`: the device accepts unsegmented TCP packets with ECN.
const DEVICE_TCP_CONGESTION: u64 = 1 << 13;
/// `VIRTIO_NET_F_GUEST_USO4`: the driver accepts unsegmented UDP packets over IPv4.
const DRIVER_UDP4: u64 = 1 << 54;
/// `VIRTIO_NET_F_GUEST_USO6`: the driver accepts unsegmented UDP packets over IPv6.
const DRIVER_UDP6: u64 = 1 << 55;
/// `VIRTIO_NET_F_HOST_USO`: the device accepts unsegmented UDP packets.
const DEVICE_UDP: u64 = 1 << 56;

/// The offloads that a tap device has on every host that Kiln supports.
const TCP: u64 = DEVICE_CHECKSUM
    | DRIVER_CHECKSUM
    | DRIVER_TCP4
    | DRIVER_TCP6
    | DRIVER_TCP_CONGESTION
    | DEVICE_TCP4
    | DEVICE_TCP6
    | DEVICE_TCP_CONGESTION;

/// Returns the offload features to offer to the driver.
pub(crate) fn features(has_udp_segmentation: bool) -> u64 {
    if has_udp_segmentation {
        TCP | DRIVER_UDP4 | DRIVER_UDP6 | DEVICE_UDP
    } else {
        TCP
    }
}

/// Returns the tap flags (`TUN_F_*`) for a driver that accepted these features. An offload is left
/// out if the driver did not accept another one that it depends on, because the kernel rejects such
/// a combination.
pub(crate) fn for_tap(features: u64) -> c_uint {
    let has = |wanted: u64| features & wanted == wanted;
    if !has(DRIVER_CHECKSUM) {
        return 0;
    }
    let mut flags = TUN_F_CSUM;
    for (feature, flag) in [(DRIVER_TCP4, TUN_F_TSO4), (DRIVER_TCP6, TUN_F_TSO6)] {
        if has(feature) {
            flags |= flag;
            if has(DRIVER_TCP_CONGESTION) {
                flags |= TUN_F_TSO_ECN;
            }
        }
    }
    if has(DRIVER_UDP4 | DRIVER_UDP6) {
        flags |= UDP_SEGMENTATION;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_leaves_to_the_driver_only_what_it_takes() {
        assert_eq!(for_tap(0), 0);
        assert_eq!(for_tap(features(true) & !DRIVER_CHECKSUM), 0);
        assert_eq!(for_tap(DRIVER_CHECKSUM), TUN_F_CSUM);
        let congestion = DRIVER_CHECKSUM | DRIVER_TCP_CONGESTION;
        assert_eq!(for_tap(congestion), TUN_F_CSUM);
        let tcp6 = TUN_F_CSUM | TUN_F_TSO6 | TUN_F_TSO_ECN;
        assert_eq!(for_tap(congestion | DRIVER_TCP6), tcp6);
        assert_eq!(for_tap(DRIVER_CHECKSUM | DRIVER_UDP4), TUN_F_CSUM);
        let all = tcp6 | TUN_F_TSO4;
        assert_eq!(for_tap(features(false)), all);
        assert_eq!(for_tap(features(true)), all | UDP_SEGMENTATION);
    }
}
