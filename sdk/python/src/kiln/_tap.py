"""Tap devices for the children of a VM."""

import ctypes
import errno
import os
import socket
import struct
import sys
import time

_HEADER_SIZE = 12
"""The size of the virtio header before each frame."""

# The ioctl requests of /dev/net/tun, from linux/if_tun.h, and one of sockets.
_SET_INTERFACE = 0x400454CA
_SET_HEADER_SIZE = 0x400454D8
_GET_MTU = 0x8921
_ETHTOOL = 0x8946

_GET_LINK = 0xA
"""``ETHTOOL_GLINK``, from linux/ethtool.h."""

_GET_CHANNELS = 0x3C
"""``ETHTOOL_GCHANNELS``, from linux/ethtool.h."""

# IFF_TAP, IFF_NO_PI and IFF_VNET_HDR.
_FLAGS = 0x0002 | 0x1000 | 0x4000

_MULTI_QUEUE = 0x0100
"""``IFF_MULTI_QUEUE``."""


_PATIENCE = 0.5
"""The time limit in seconds for a device in use to become free. It is the same in Kiln."""

_INTERVAL = 0.001
"""The time in seconds between two attempts to open a device in use."""


def open_tap(name: str, queues: int) -> tuple[list[int], int]:
    """Opens a tap device, and returns a file for each of its queues, and its MTU.

    If the device is in use, this waits for up to 500 ms, for two reasons. The kernel closes the
    files of a killed VM process only at the end of its exit. If a VM process forks or starts a
    program while it closes the device, the new process has a copy of the open file until it closes
    the copy or calls ``exec``.
    """
    end = time.monotonic() + _PATIENCE
    while True:
        try:
            return _open_unused_tap(name, queues)
        except OSError as error:
            if error.errno != errno.EBUSY or time.monotonic() >= end:
                raise
        time.sleep(_INTERVAL)


def _open_unused_tap(name: str, queues: int) -> tuple[list[int], int]:
    """Does the same, but fails with ``EBUSY`` at once if the device is in use."""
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
            queue_counts = _queues_of(any_socket, interface)
            if queue_counts is None:
                # Before Linux 6.10, the kernel does not report the queues of tap devices. A device
                # that is up then has a link only while a program uses it.
                is_in_use = _has_link(any_socket, interface)
                has_several = not is_in_use and _accepts_several_queues(interface)
            else:
                possible, attached = queue_counts
                has_several = possible > 1
                # The kernel would let several VMs share the device.
                is_in_use = has_several and attached > 0
        except OSError as error:
            raise OSError(error.errno, f"tap device {name}: {error.strerror}") from error
    (mtu,) = struct.unpack_from("i", answer, 16)
    if is_in_use:
        raise OSError(errno.EBUSY, f"tap device {name} is in use")
    if queues > 1 and not has_several:
        raise OSError(errno.EINVAL, f"tap device {name} has one queue: it lacks `multi_queue`")
    opened: list[int] = []
    try:
        for _ in range(queues):
            opened.append(_open_tun())
            _attach(opened[-1], interface, has_several)
            fcntl.ioctl(opened[-1], _SET_HEADER_SIZE, struct.pack("i", _HEADER_SIZE))
        if has_several and _has_other_queues(interface, queues):
            raise OSError(errno.EBUSY, os.strerror(errno.EBUSY))
    except OSError as error:
        for file in opened:
            os.close(file)
        raise OSError(error.errno, f"tap device {name}: {error.strerror}") from error
    return opened, mtu


def _open_tun() -> int:
    """Returns a new file that can be attached to a tap device."""
    return os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK | os.O_CLOEXEC)


def _attach(file: int, interface: bytes, has_several: bool) -> None:
    """Attaches a file to a tap device as a queue."""
    import fcntl

    flags = _FLAGS | _MULTI_QUEUE if has_several else _FLAGS
    fcntl.ioctl(file, _SET_INTERFACE, struct.pack("16sH22x", interface, flags))


def _accepts_several_queues(interface: bytes) -> bool:
    """Returns whether an unused tap device has the flag ``multi_queue``."""
    file = _open_tun()
    try:
        _attach(file, interface, has_several=True)
    except OSError as error:
        # The kernel refuses a flag that differs from that of the device.
        if error.errno == errno.EINVAL:
            return False
        raise
    finally:
        os.close(file)
    return True


def _has_other_queues(interface: bytes, own: int) -> bool:
    """Returns whether a tap device has more queues than the caller has attached.

    Another program may have opened the device at the same time, and the kernel would then divide
    the frames between both.
    """
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as any_socket:
        queue_counts = _queues_of(any_socket, interface)
    return queue_counts is not None and queue_counts[1] > own


def _queues_of(any_socket: socket.socket, interface: bytes) -> tuple[int, int] | None:
    """Returns the number of queues that a tap device can have, and the number in use.

    Returns ``None`` if the kernel does not report them.
    """
    # The struct ethtool_channels: a command, the maximum numbers, and the current ones.
    channels = (ctypes.c_uint32 * 9)(_GET_CHANNELS)
    try:
        _ask_ethtool(any_socket, interface, channels)
    except OSError as error:
        return None if error.errno == errno.EOPNOTSUPP else (0, 0)
    return channels[4], channels[8]


def _has_link(any_socket: socket.socket, interface: bytes) -> bool:
    """Returns whether a network device has a link.

    A tap device has one while it is up and a file is attached to it.
    """
    # The struct ethtool_value: a command and the response.
    link = (ctypes.c_uint32 * 2)(_GET_LINK)
    try:
        _ask_ethtool(any_socket, interface, link)
    except OSError:
        return False
    return link[1] != 0


def _ask_ethtool(
    any_socket: socket.socket, interface: bytes, request: "ctypes.Array[ctypes.c_uint32]"
) -> None:
    """Sends a request about a network device to the kernel, which writes the response to it."""
    import fcntl

    message = struct.pack("16sP", interface, ctypes.addressof(request)).ljust(40, b"\0")
    fcntl.ioctl(any_socket, _ETHTOOL, message)
