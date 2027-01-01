"""The parameters and the result of a fork."""

import os
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any

from ._models import HostProcess, Vm
from .errors import ProblemError

if TYPE_CHECKING:
    from .client import Client


@dataclass(slots=True)
class Overlay:
    """A new overlay for a disk, which receives all later writes of the guest.

    Exactly one of the fields must be set.
    """

    path: "str | os.PathLike[str] | None" = None
    """The path of a file that does not exist yet."""

    temporary_directory: "str | os.PathLike[str] | None" = None
    """The directory for an unnamed overlay that is deleted with the VM."""

    def __post_init__(self) -> None:
        if (self.path is None) == (self.temporary_directory is None):
            raise ValueError("an overlay requires either a path or a temporary directory")


@dataclass(slots=True)
class ChildNetwork:
    """The backend of a network card of a child.

    The guest keeps its addresses, so this must be another network than that of the parent.
    """

    tap: str | None = None
    """The name of a tap device in the network namespace of this program.

    The fork opens it, unless ``device`` is set.
    """

    device: int | None = None
    """An open tap device with a header of 12 bytes before each frame, for example from another
    namespace. If the parent has a ``user`` network, this is a stream socket that is connected to
    passt with an MTU of 65520."""

    other_queues: Sequence[int] = ()
    """The files of the other queues of ``device``, if the network card has several ``queues``."""

    mtu: int | None = None
    """The MTU of ``device`` in bytes. It must equal that of the parent."""

    address: str | None = None
    """The address of the guest as seen from the host, if there is one."""

    rules: int | None = None
    """A file that the child keeps open as long as it uses the network, such as the socket that owns
    the packet filter rules of the host."""

    ports: Sequence[str] = ()
    """The ports of the host that passt forwards to the guest."""

    vhost: Sequence[int] = ()
    """Open files of ``/dev/vhost-net``, one for each queue of ``device``, if the network card has
    ``vhost``. Without them, Kiln serves the card of a child itself. The fork opens these files for
    the device in ``tap``.

    Such a file keeps the memory of the child allocated, so close it after the fork, and use it for
    only one VM."""

    def __post_init__(self) -> None:
        if self.device is None and self.tap is None:
            raise ValueError("a network requires a tap device or an open device")
        if self.device is not None and self.mtu is None:
            raise ValueError("an open device requires its MTU")

    def close(self) -> None:
        """Closes all files of the network. VMs that use the network keep it."""
        for file in (self.device, self.rules, *self.other_queues, *self.vhost):
            if file is not None:
                os.close(file)
        self.device, self.rules, self.other_queues, self.vhost = None, None, (), ()


@dataclass(slots=True)
class Child:
    """A VM that :meth:`kiln.Client.fork` creates."""

    name: str
    """The name of the child."""

    socket: "str | os.PathLike[str]"
    """The path of the API socket of the child.

    The fork creates the socket, and removes it if the child is not created. The caller must remove
    it afterwards.
    """

    vsock: "str | os.PathLike[str] | None" = None
    """The path of the socket for connections from the host to the guest.

    It is required if the parent has one. The fork creates and removes it like ``socket``.
    """

    cid: int | None = None
    """The vsock context ID of the guest. The default is a random one."""

    networks: Mapping[str, ChildNetwork] = field(default_factory=dict)
    """The new backend of each network card of the parent, by ID."""

    disks: Mapping[str, Overlay] = field(default_factory=dict)
    """The new overlays, by disk ID.

    For each missing disk, the fork creates an overlay of the same kind as that of the parent: a
    temporary one in the same directory, or a file next to the old one, such as ``web.overlay.1``.
    This program must be able to read the old one, and checks that the file is an overlay, because
    the parent's process reports the path. If you do not trust its guest, specify the new overlays
    yourself.
    """

    metadata: Mapping[str, Any] | None = None
    """The document that the guest can read about itself. The default is that of the parent."""

    stdin: int | None = None
    """The standard input of the process. The default is that of the parent."""

    stdout: int | None = None
    """The standard output of the process. The default is that of the parent.

    It receives the output of the guest, unless the parent has no console.
    """

    stderr: int | None = None
    """The standard error of the process, which receives the error messages of Kiln. The default is
    that of the parent."""

    keep_output: str | None = None
    """The amount of the newest output that ``stdout`` keeps, such as ``4MiB``, if it is a file."""


@dataclass(slots=True)
class ForkedChild:
    """A child of a VM."""

    name: str
    """The name of the child."""

    client: "Client"
    """A client of the child's process. Its requests wait until the VM exists."""

    process: HostProcess | None = None
    """The process of the child, if it exists."""

    error: ProblemError | None = None
    """The error if the host could not create the process. The child then does not exist."""


@dataclass(slots=True)
class Forks:
    """The result of a fork."""

    vm: Vm
    """The current state of the parent.

    Its disks have new overlays if the guest had written data.
    """

    children: list[ForkedChild]
    """The children in the order of the request."""
