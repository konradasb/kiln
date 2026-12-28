"""Open files that a request refers to as ``/dev/fd/N`` instead of a path.

``/dev/fd/N/NAME`` is a file in an open directory.
"""

import re
from collections.abc import Iterable, Iterator

from ._models import (
    DiskOverrides,
    DiskSpec,
    NetworkOverrides,
    NetworkSpec,
    SavedVm,
    SpecOverrides,
    VmSpec,
)

_DESCRIPTOR = re.compile(r"/dev/fd/(0|[1-9][0-9]*)(?:/|\Z)", re.ASCII)


def descriptors(document: VmSpec | SavedVm) -> list[int]:
    """Returns the file descriptors in the order in which Kiln expects the open files."""
    if isinstance(document, SavedVm):
        paths = [document.path, *document.parents, document.memory.socket]
        paths += [*document.files.values(), *_paths(document.overrides)]
    else:
        paths = [*_paths(document)]
    matches = (_DESCRIPTOR.match(str(path)) for path in paths if path is not None)
    return sorted({int(match[1]) for match in matches if match})


def _paths(document: VmSpec | SpecOverrides) -> Iterator[str | None]:
    """Returns all fields that can refer to an open file."""
    boot = document.boot
    yield from (boot.kernel, boot.firmware, boot.initramfs, document.serial.path)
    if isinstance(document, VmSpec):
        yield from _disk_paths(document.disks)
        yield from _network_paths(document.networks)
        yield from (share.path for share in document.shares)
        yield from (device.socket for device in document.vhost_user)
        yield from (device.path for device in document.pmem)
    else:
        yield from _disk_paths(document.disks.values())
        yield from _network_paths(document.networks.values())
        yield from (share.path for share in document.shares.values())
        yield from (device.socket for device in document.vhost_user.values())
        yield from (device.path for device in document.pmem.values())
    if document.vsock is not None:
        yield document.vsock.socket
        yield from (document.vsock.host_ports or {}).values()


def _disk_paths(disks: Iterable[DiskSpec | DiskOverrides]) -> Iterator[str | None]:
    for disk in disks:
        yield from (disk.path, disk.overlay, disk.temporary_overlay, *(disk.layers or ()))


def _network_paths(networks: Iterable[NetworkSpec | NetworkOverrides]) -> Iterator[str | None]:
    for network in networks:
        yield from (network.tap, network.socket)
