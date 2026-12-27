"""Tap devices for the children of a VM."""

import ctypes
import errno
import os
import socket
import struct
import sys

_HEADER_SIZE = 12
"""The size of the virtio header before each frame."""

# The ioctl requests of /dev/net/tun, from linux/if_tun.h, and one of sockets.
_SET_INTERFACE = 0x400454CA
_SET_HEADER_SIZE = 0x400454D8
_GET_MTU = 0x8921
_ETHTOOL = 0x8946

_GET_CHANNELS = 0x3C
"""``ETHTOOL_GCHANNELS``, from linux/ethtool.h."""

# IFF_TAP, IFF_NO_PI and IFF_VNET_HDR.
_FLAGS = 0x0002 | 0x1000 | 0x4000

_MULTI_QUEUE = 0x0100
"""``IFF_MULTI_QUEUE``."""


def open_tap(name: str, queues: int) -> tuple[list[int], int]:
    """Opens a tap device, and returns a file for each of its queues, and its MTU."""
    if sys.platform != "linux":
        raise OSError(errno.ENOTSUP, "tap devices are available only on Linux")
    import fcntl

    interface = name.encode()
    if not 0 < len(interface) < 16:
        raise ValueError(f"{name!r} is not a valid name for a network device")
    # The kernel would create a missing device, which would not be connected to anything.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as any_socket:
        try:
            answer = fcntl.ioctl(any_socket, _GET_MTU, struct.pack("16s24x", interface))
            possible, attached = _queues_of(any_socket, interface)
        except OSError as error:
            raise OSError(error.errno, f"tap device {name}: {error.strerror}") from error
    (mtu,) = struct.unpack_from("i", answer, 16)
    flags = _FLAGS
    if possible > 1:
        # The kernel would let several VMs share the device.
        if attached:
            raise OSError(errno.EBUSY, f"tap device {name} is in use")
        flags |= _MULTI_QUEUE
    elif queues > 1:
        raise OSError(errno.EINVAL, f"tap device {name} has one queue: it lacks `multi_queue`")
    opened: list[int] = []
    try:
        for _ in range(queues):
            opened.append(os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK | os.O_CLOEXEC))
            fcntl.ioctl(opened[-1], _SET_INTERFACE, struct.pack("16sH22x", interface, flags))
            fcntl.ioctl(opened[-1], _SET_HEADER_SIZE, struct.pack("i", _HEADER_SIZE))
    except OSError as error:
        for file in opened:
            os.close(file)
        raise OSError(error.errno, f"tap device {name}: {error.strerror}") from error
    return opened, mtu


def _queues_of(any_socket: socket.socket, interface: bytes) -> tuple[int, int]:
    """Returns the number of queues that a tap device can have, and the number in use.

    Both are zero if the kernel does not report them, as for other interfaces.
    """
    import fcntl

    # The struct ethtool_channels: a command, the maximum numbers, and the current ones.
    channels = (ctypes.c_uint32 * 9)(_GET_CHANNELS)
    request = struct.pack("16sP", interface, ctypes.addressof(channels)).ljust(40, b"\0")
    try:
        fcntl.ioctl(any_socket, _ETHTOOL, request)
    except OSError:
        return 0, 0
    return channels[4], channels[8]
