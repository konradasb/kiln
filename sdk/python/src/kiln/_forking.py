"""Creates the files for a fork, and removes unused ones.

The process of a VM cannot open files, so this program creates and sends them.
"""

import contextlib
import os
import re
import socket
import stat
from collections.abc import Callable, Mapping, Sequence
from itertools import count
from pathlib import Path
from typing import TYPE_CHECKING

from . import _models as models
from ._connection import check_file_count
from ._created_socket import CreatedSocket
from ._devices import direct_flag, make_temporary_overlay
from ._overlay_header import check_overlay
from ._tap import open_tap
from ._vhost import open_vhost
from .errors import InvalidResponseError, KilnError, ProblemError
from .forks import Child, ChildNetwork, ForkedChild, Forks, Overlay

if TYPE_CHECKING:
    from .client import Client

_PATIENCE = 5


class Forking:
    """The files for a fork. Files that turn out to be unnecessary are removed."""

    answer = models.Forks
    """The type of the response."""

    def __init__(
        self,
        parent: str,
        vm: models.Vm,
        children: Sequence[Child],
        overlays: Mapping[str, Overlay],
        new_client: "Callable[[str | CreatedSocket, float | None], Client]",
        *,
        paused: bool,
    ) -> None:
        self._parent = parent
        self._vm = vm
        self._children = children
        self._new_client = new_client
        self._opened: list[int] = []
        self._made: list[str] = []
        self._sockets: dict[str, CreatedSocket] = {}
        self.files: list[int] = []
        """The files that are sent with the request."""
        # The VM and each child get two files for each overlay.
        with_overlay = [disk for disk in vm.spec.disks if _has_overlay(disk)]
        check_file_count(2 * len(with_overlay) * (1 + len(children)))
        try:
            self.request = models.CreateForks(
                disks=self._overlays(overlays),
                children=[self._child(child) for child in children],
                start=not paused,
            )
            """The request."""
        except BaseException:
            self._close()
            self._remove(self._made)
            raise

    def finish(self, answer: models.Forks) -> Forks:
        """Removes unused files, and returns the VM and its children."""
        if len(answer.children) != len(self._children):
            raise InvalidResponseError(
                f"the response has {len(answer.children)} children instead of {len(self._children)}"
            )
        result = Forks(vm=answer.vm, children=[])
        # If the guest had written no data, the VM keeps its overlay.
        used = _overlays_of(answer.vm)
        unused = [disk.overlay for disk in self.request.disks.values() if disk.overlay not in used]
        for child, sent, forked in zip(
            self._children, self.request.children, answer.children, strict=True
        ):
            if forked.process is None and forked.problem is None:
                raise InvalidResponseError(
                    f"the child {child.name} has neither a process nor an error"
                )
            client = self._new_client(os.fspath(child.socket), None)
            error = ProblemError(forked.problem) if forked.problem else None
            result.children.append(ForkedChild(forked.name, client, forked.process, error))
            if forked.process is None:
                unused.append(os.fspath(child.socket))
                unused.append(sent.vsock.socket if sent.vsock else None)
                unused += [disk.overlay for disk in sent.disks.values()]
        # A file that cannot be removed does no harm.
        with contextlib.suppress(OSError):
            self._remove([path for path in unused if path])
        return result

    def __enter__(self) -> "Forking":
        return self

    def __exit__(self, kind: type[BaseException] | None, *_: object) -> None:
        self._close()
        if kind is None:
            return
        if not issubclass(kind, ProblemError):
            self._end_children()
        self._remove_unused()

    def _close(self) -> None:
        for file in self._opened:
            os.close(file)
        self._opened.clear()

    def _end_children(self) -> None:
        """Kills the existing children after a fork without a response.

        This program has closed its copies of their sockets, so only the children themselves can
        answer on them. The request waits while a child is being created.
        """
        for child in self._children:
            with contextlib.suppress(KilnError, TimeoutError):
                created = self._sockets[os.fspath(child.socket)]
                self._new_client(created, _PATIENCE).delete(child.name)

    def _remove_unused(self) -> None:
        """Removes the files of a failed fork.

        The VM itself may nevertheless write to its new overlays.
        """
        used: set[str | None] = set()
        # If the overlay in use is unknown, the file may contain data and is kept.
        is_known = False
        try:
            vm = self._new_client(self._parent, _PATIENCE).vm(self._vm.name)
            used = _overlays_of(vm)
            is_known = True
        except TimeoutError:
            # The VM is still busy, possibly with the fork.
            used = {disk.overlay for disk in self.request.disks.values()}
        except KilnError:
            pass
        self._remove([p for p in self._made if p not in used and (is_known or not _has_content(p))])

    def _remove(self, paths: Sequence[str]) -> None:
        """Removes files, except for sockets that another process has replaced."""
        for path in paths:
            if path in self._sockets:
                self._sockets[path].remove()
            else:
                Path(path).unlink(missing_ok=True)

    def _pass(self, file: int) -> models.PassedFile:
        self.files.append(file)
        return models.PassedFile(fd=len(self.files) - 1)

    def _pass_optional(self, file: int | None) -> models.PassedFile | None:
        return None if file is None else self._pass(file)

    def _child(self, child: Child) -> models.NewChild:
        vsock = None
        if child.vsock is not None:
            path = os.path.abspath(child.vsock)
            vsock = models.NewVsock(listener=self._listen(path), socket=path, cid=child.cid)
        return models.NewChild(
            name=child.name,
            listener=self._listen(os.fspath(child.socket)),
            stdin=self._pass_optional(child.stdin),
            stdout=self._pass_optional(child.stdout),
            stderr=self._pass_optional(child.stderr),
            keep=child.keep_output,
            vsock=vsock,
            networks={
                name: self._network(name, network) for name, network in child.networks.items()
            },
            disks=self._overlays(child.disks),
            metadata=None if child.metadata is None else dict(child.metadata),
        )

    def _listen(self, path: str) -> models.PassedFile:
        """Creates a listening socket that only this user can connect to."""
        # The socket is created under a temporary name, because it exists before its permissions are
        # set.
        unfinished = f"{path}.{os.getpid()}"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(unfinished)
            try:
                Path(unfinished).chmod(0o600)
                listener.listen()
                # Unlike a rename, a link does not replace an existing file.
                os.link(unfinished, path)
                self._made.append(path)
            finally:
                Path(unfinished).unlink()
            self._sockets[path] = CreatedSocket(path)
            self._opened.append(os.dup(listener.fileno()))
        return self._pass(self._opened[-1])

    def _network(self, card: str, network: ChildNetwork) -> models.NewNetwork:
        device, others, mtu = network.device, list(network.other_queues), network.mtu
        vhost = list(network.vhost)
        if device is None:
            cards = (spec for spec in self._vm.spec.networks if spec.id == card)
            parent = next(cards, models.NetworkSpec())
            opened, mtu = open_tap(network.tap or "", parent.queues or 1)
            self._opened.extend(opened)
            device, *others = opened
            # Without these files, Kiln serves the card itself.
            with contextlib.suppress(OSError):
                vhost = open_vhost(parent)
                self._opened.extend(vhost)
        return models.NewNetwork(
            device=self._pass(device),
            other_queues=[self._pass(queue) for queue in others],
            mtu=mtu or 0,
            tap=network.tap,
            address=network.address,
            rules=self._pass_optional(network.rules),
            ports=list(network.ports),
            vhost=[self._pass(connection) for connection in vhost],
        )

    def _overlays(self, chosen: Mapping[str, Overlay]) -> dict[str, models.NewOverlay]:
        """Creates a new overlay for each disk with an overlay, as specified or of the same kind."""
        with_overlay = {disk.id for disk in self._vm.spec.disks if _has_overlay(disk)}
        for disk_id in chosen:
            if disk_id not in with_overlay:
                raise ValueError(f"the VM has no disk {disk_id} with an overlay")
        overlays = {}
        for disk in self._vm.spec.disks:
            if disk.id is None or not _has_overlay(disk):
                continue
            if disk.id in chosen:
                overlays[disk.id] = self._overlay(disk, chosen[disk.id])
            elif (disk.temporary_overlay or disk.overlay or "").startswith("/dev/fd/"):
                # The number was only valid for the request that created the VM.
                raise ValueError(
                    f"the overlay of the disk {disk.id} was passed as a file descriptor, so the "
                    "location of a new one must be specified"
                )
            elif disk.temporary_overlay:
                overlay = Overlay(temporary_directory=disk.temporary_overlay)
                overlays[disk.id] = self._overlay(disk, overlay)
            else:
                overlays[disk.id] = self._overlay_beside(disk)
        return overlays

    def _overlay_beside(self, disk: models.DiskSpec) -> models.NewOverlay:
        """Creates a file next to the overlay of a disk, with the next unused number."""
        check_overlay(disk.overlay or "")
        # An earlier fork may have added a number.
        path = re.sub(r"\.\d+$", "", disk.overlay or "")
        for number in count(1):
            with contextlib.suppress(FileExistsError):
                return self._overlay(disk, Overlay(path=f"{path}.{number}"))
        raise AssertionError("the numbers are infinite")

    def _overlay(self, disk: models.DiskSpec, overlay: Overlay) -> models.NewOverlay:
        """Creates an overlay for a fork of the disk and opens it twice.

        A process that later uses it as a layer must not be able to modify it.
        """
        flag = direct_flag(disk)
        if overlay.temporary_directory is not None:
            directory = os.path.abspath(overlay.temporary_directory)
            # The name is unique and is removed immediately.
            writable, path = make_temporary_overlay(directory, flag)
            self._opened.append(writable)
            try:
                self._opened.append(os.open(path, os.O_RDONLY | flag))
            finally:
                Path(path).unlink()
            place = {"temporary_overlay": directory}
        else:
            path = os.path.abspath(overlay.path or "")
            # A file system that refuses the flag can do so after it has created the file, so the
            # file is created without it.
            self._opened.append(os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600))
            self._made.append(path)
            writable = os.open(path, os.O_RDWR | flag)
            self._opened.append(writable)
            self._opened.append(os.open(path, os.O_RDONLY | flag))
            place = {"overlay": path}
        return models.NewOverlay(
            writable=self._pass(writable), readable=self._pass(self._opened[-1]), **place
        )


def _has_overlay(disk: models.DiskSpec) -> bool:
    """Returns whether the writes of the guest go to an overlay."""
    return bool(disk.overlay or disk.temporary_overlay)


def _overlays_of(vm: models.Vm) -> set[str | None]:
    """Returns the overlays of a VM, including those that another fork has made layers."""
    return {path for disk in vm.spec.disks for path in [disk.overlay, *disk.layers]}


def _has_content(path: str) -> bool:
    try:
        status = os.lstat(path)
    except OSError:
        return False
    return stat.S_ISREG(status.st_mode) and status.st_size > 0
