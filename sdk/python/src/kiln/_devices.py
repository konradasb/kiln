"""Opens the files of devices that are added to a running VM.

The process of a VM cannot open files, so this program opens and sends them.
"""

import contextlib
import dataclasses
import errno
import os
import stat
import tempfile
from itertools import count
from pathlib import Path

from . import _models as models
from ._disk_server import connect, connect_to_back_end
from ._overlay_use import OverlayUse
from ._tap import open_tap
from ._vfio import find_vfio_files
from ._vhost import open_vhost
from .forks import ChildNetwork


def direct_flag(disk: models.DiskSpec) -> int:
    """Returns the flag that every open of a file of the disk needs.

    The process of a VM cannot change the flags of a file that it receives. Only Linux has
    ``O_DIRECT``, and Kiln supports direct I/O only there.
    """
    return getattr(os, "O_DIRECT", 0) if disk.direct_io else 0


def make_temporary_overlay(directory: str, flag: int) -> tuple[int, str]:
    """Creates an empty file with a unique name, and returns it with its path."""
    file, path = tempfile.mkstemp(prefix=".kiln-overlay-", dir=directory)
    if not flag:
        return file, path
    # The function accepts no flags.
    os.close(file)
    try:
        return os.open(path, os.O_RDWR | flag), path
    except OSError:
        Path(path).unlink()
        raise


class NewDevice:
    """The files of a new device. They are closed at the end of the ``with`` block."""

    def __init__(self) -> None:
        self.files: list[int] = []
        """The files that are sent with the request."""
        self.overlay: OverlayUse | None = None
        """The use of the persistent overlay, if the disk has one."""
        self._opened: list[int] = []

    def __enter__(self) -> "NewDevice":
        return self

    def __exit__(self, *_: object) -> None:
        for file in self._opened:
            os.close(file)
        self._opened.clear()
        if self.overlay:
            self.overlay.end()

    def disk(self, disk: models.DiskSpec) -> models.AddDisk:
        """Opens the files of a disk, and creates its overlay if it does not exist.

        If the disk has a disk server, this method connects to it.
        """
        if disk.referenced_files:
            raise ValueError(
                "a disk with referenced files cannot be added to a running VM; "
                "convert its image with `kiln disk convert`"
            )
        places = {
            name: os.path.abspath(path)
            for name in ("path", "overlay", "temporary_overlay")
            if (path := getattr(disk, name)) is not None
        }
        disk = dataclasses.replace(disk, **places)
        if disk.overlay is not None:
            self.overlay = OverlayUse(disk.overlay)
        if disk.server is not None:
            connection, directory = connect(disk.path, disk.server)
            self._opened += (connection, directory)
            return models.AddDisk(
                disk=disk,
                image=self._pass(connection),
                server_directory=self._pass(directory),
                overlay=self._overlay(disk),
            )
        has_overlay = disk.overlay is not None or disk.temporary_overlay is not None
        flags = _flags_of_image(disk.path, disk.read_only or has_overlay)
        image = self._open(disk.path, flags | direct_flag(disk))
        return models.AddDisk(disk=disk, image=image, overlay=self._overlay(disk))

    def network(self, card: models.NetworkSpec, backend: ChildNetwork | None) -> models.AddNetwork:
        """Opens the tap device of a network card, unless the backend has an open device.

        If the card has ``vhost``, this method also opens ``/dev/vhost-net``.
        """
        if backend is None:
            if card.tap is None:
                raise ValueError("the network card requires a tap device or an open device")
            backend = ChildNetwork(tap=card.tap)
        device, others, mtu = backend.device, list(backend.other_queues), backend.mtu
        vhost = list(backend.vhost)
        if device is None:
            opened, mtu = open_tap(backend.tap or "", card.queues or 1)
            self._opened.extend(opened)
            device, *others = opened
            vhost = open_vhost(card)
            self._opened.extend(vhost)
        return models.AddNetwork(
            network=card,
            device=self._pass(device),
            other_queues=[self._pass(queue) for queue in others],
            mtu=mtu or 0,
            rules=None if backend.rules is None else self._pass(backend.rules),
            address=backend.address,
            vhost=[self._pass(connection) for connection in vhost],
        )

    def share(self, share: models.ShareSpec) -> models.AddShare:
        """Opens a shared directory.

        The process that serves the directory lets the guest write only with ``O_APPEND``, which has
        no other effect on a directory.
        """
        share = dataclasses.replace(share, path=os.path.abspath(share.path))
        flags = os.O_RDONLY | os.O_DIRECTORY | (0 if share.read_only else os.O_APPEND)
        return models.AddShare(share=share, directory=self._open(share.path, flags))

    def vhost_user(self, device: models.VhostUserSpec) -> models.AddVhostUser:
        """Connects to the back end of a vhost-user device."""
        device = dataclasses.replace(device, socket=os.path.abspath(device.socket))
        connection, directory = connect_to_back_end(device.socket)
        self._opened += (connection, directory)
        return models.AddVhostUser(
            vhost_user=device,
            connection=self._pass(connection),
            directory=self._pass(directory),
        )

    def pmem(self, device: models.PmemSpec) -> models.AddPmem:
        """Opens the image of a pmem device."""
        device = dataclasses.replace(device, path=os.path.abspath(device.path))
        flags = _flags_of_image(device.path, device.read_only)
        return models.AddPmem(pmem=device, image=self._open(device.path, flags))

    def host_device(self, device: models.HostDeviceSpec) -> models.AddHostDevice:
        """Opens the files of a PCI device of the host."""
        files = find_vfio_files(device.address)
        return models.AddHostDevice(
            host_device=device,
            device=self._open(str(files.device), os.O_RDWR),
            memory=self._open(str(files.memory), os.O_RDWR),
            group=files.group,
        )

    def _overlay(self, disk: models.DiskSpec) -> models.OverlayFiles | None:
        """Opens an overlay twice. The second file is read-only, for a later fork."""
        flag = direct_flag(disk)
        if disk.temporary_overlay is not None:
            writable, path = make_temporary_overlay(disk.temporary_overlay, flag)
            self._opened.append(writable)
            new = self._pass(writable)
            try:
                readable = self._open(path, os.O_RDONLY | flag)
                return models.OverlayFiles(writable=new, readable=readable)
            finally:
                Path(path).unlink()
        if disk.overlay is None:
            return None
        # A file system that refuses the flag can do so after it has created the file, so the file
        # is created without it.
        with contextlib.suppress(FileExistsError):
            self._opened.append(os.open(disk.overlay, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600))
            if self.overlay:
                self.overlay.is_new = True
        new = self._open(disk.overlay, os.O_RDWR | flag)
        readable = self._open(disk.overlay, os.O_RDONLY | flag)
        return models.OverlayFiles(writable=new, readable=readable)

    def _open(self, path: str, flags: int) -> models.PassedFile:
        self._opened.append(os.open(path, flags, 0o600))
        return self._pass(self._opened[-1])

    def _pass(self, file: int) -> models.PassedFile:
        self.files.append(file)
        return models.PassedFile(fd=len(self.files) - 1)


def has_share(vm: models.Vm, tag: str) -> bool:
    """Returns whether a shared directory has this tag."""
    return any(share.tag == tag for share in vm.spec.shares)


def has_device(vm: models.Vm, device: str) -> bool:
    """Returns whether a device of the VM other than a shared directory has this ID."""
    disks = (disk.id for disk in vm.spec.disks)
    networks = (network.id for network in vm.spec.networks)
    vhost_user = (served.id for served in vm.spec.vhost_user)
    pmem = (image.id for image in vm.spec.pmem)
    hosts = (host.id for host in vm.spec.host_devices)
    return device in (*disks, *networks, *vhost_user, *pmem, *hosts)


def free_id(vm: models.Vm, prefix: str) -> str:
    """Returns the first ID with this prefix that no device of the VM has."""
    names = (f"{prefix}{number}" for number in count())
    return next(name for name in names if not has_device(vm, name) and not has_share(vm, name))


def _flags_of_image(path: str, is_read_only: bool | None) -> int:
    # The open of a FIFO could block forever.
    mode = Path(path).stat().st_mode
    if not stat.S_ISREG(mode) and not stat.S_ISBLK(mode):
        raise OSError(errno.EINVAL, "neither a regular file nor a block device", path)
    if is_read_only:
        return os.O_RDONLY
    # The exclusive open fails if the host has mounted the device.
    return os.O_RDWR | (os.O_EXCL if stat.S_ISBLK(mode) else 0)
