"""Finds the files for the PCI devices of the host."""

import errno
import re
from pathlib import Path
from typing import NamedTuple

_ADDRESS = re.compile(r"(?:([0-9a-f]{4,8}):)?([0-9a-f]{2}:[01][0-9a-f]\.[0-7])")
"""The address of a PCI device: an optional domain, and the rest."""


class VfioFiles(NamedTuple):
    """The paths of the files for a PCI device of the host."""

    device: Path
    """The file of the device, or that of its IOMMU group."""
    memory: Path
    """The file for the memory that the device can access."""
    group: int | None
    """The number of the IOMMU group, if ``device`` is the file of the group."""


def find_vfio_files(address: str, root: Path = Path("/")) -> VfioFiles:
    """Finds the files for the device at this PCI address.

    VFIO has two interfaces: the newer one has a file for each device, and the older one has a file
    for each IOMMU group. The newer one takes precedence, as in Kiln itself. The directory ``root``
    contains ``sys`` and ``dev``.
    """
    address = _canonical(address)
    device = root / "sys/bus/pci/devices" / address
    if not device.exists():
        raise OSError(errno.ENODEV, f"the host has no PCI device {address}")
    name = next((entry.name for entry in device.glob("vfio-dev/*")), None)
    if name is None and _target(device / "driver") != "vfio-pci":
        raise OSError(errno.ENODEV, f"the PCI device {address} is not bound to vfio-pci")
    own, memory = root / f"dev/vfio/devices/{name}", root / "dev/iommu"
    if name is not None and own.exists() and memory.exists():
        return VfioFiles(own, memory, None)
    group = _target(device / "iommu_group")
    if group is None:
        raise OSError(errno.ENODEV, f"the PCI device {address} has no IOMMU group")
    return VfioFiles(root / f"dev/vfio/{group}", root / "dev/vfio/vfio", int(group))


def _canonical(address: str) -> str:
    """Returns an address in the form of Linux, with a domain of at least four digits."""
    match = _ADDRESS.fullmatch(address.lower())
    if match is None:
        raise ValueError(f"{address!r} is not the address of a PCI device, such as 0000:01:00.0")
    domain, rest = match.groups("0")
    return f"{int(domain, 16):04x}:{rest}"


def _target(link: Path) -> str | None:
    """Returns the file name of the target of a symbolic link."""
    return link.readlink().name if link.is_symlink() else None
