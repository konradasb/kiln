"""The template: a VM that has booted and is paused, and whose clones run the programs."""

import contextlib
import subprocess
import tempfile
from collections.abc import Iterator, Sequence
from itertools import count
from pathlib import Path

import kiln

from .limits import Limits
from .vm_process import Guest, VmProcess, in_jail, without_jail

_NAME = "template"
_DISK = "disk0"
_BOOT_SECONDS = 60


class Template:
    """A paused VM, from which :meth:`clone` creates other VMs."""

    def __init__(self, client: kiln.Client, directory: Path, overlays: Path) -> None:
        """Uses the VM of this client.

        Args:
            client: The client of a process whose VM is ready.
            directory: The directory for the sockets of the clones.
            overlays: The directory for what the clones write to their disks.

        """
        self._client = client
        self._directory = directory
        self._overlays = overlays
        self._numbers = count(1)

    @contextlib.contextmanager
    def clone(self) -> Iterator[kiln.Agent]:
        """Creates a VM with the memory and the disk of the template, and removes it at the end."""
        name = f"run-{next(self._numbers)}"
        socket, vsock = self._directory / f"{name}.sock", self._directory / f"{name}.vsock"
        # By default, the SDK would use the path of the overlays in the jail.
        overlays = {_DISK: kiln.Overlay(temporary_directory=self._overlays)}
        child = kiln.Child(name, socket, vsock=vsock, disks=overlays)
        [forked] = self._client.fork(_NAME, [child], overlays=overlays).children
        if forked.error is not None:
            raise forked.error
        try:
            yield kiln.Agent(vsock)
        finally:
            # This also kills all processes of the program.
            forked.client.delete(name)
            socket.unlink()
            vsock.unlink()


@contextlib.contextmanager
def started_template(
    guest: Guest,
    limits: Limits,
    *,
    jail_user: int | None = None,
    command: Sequence[str] = ("kiln",),
) -> Iterator[Template]:
    """Boots a template, and removes it with all of its files at the end.

    Args:
        guest: The files of the VM.
        limits: The limits for the VM and its clones.
        jail_user: The user ID for the VM processes, which then run in a jail. This requires root
            privileges.
        command: The program ``kiln``.

    """
    with tempfile.TemporaryDirectory(prefix="code-sandbox-") as name:
        directory = Path(name)
        # In a jail, the VM processes see only this directory.
        root = directory / "root"
        overlays = root / "overlays"
        overlays.mkdir(parents=True)
        if jail_user is None:
            process = without_jail(command, directory, overlays, guest)
        else:
            process = in_jail(command, root, overlays, guest, limits, jail_user)
        with process as vm_process:
            _prepare(vm_process, guest, limits)
            yield Template(vm_process.client, directory, overlays)


def _prepare(process: VmProcess, guest: Guest, limits: Limits) -> None:
    """Boots the VM, fills its page cache, and pauses it."""
    client = process.client
    client.run(
        kiln.VmSpec(
            name=_NAME,
            boot=kiln.BootSpec(kernel=process.kernel, extra_arguments=guest.kernel_arguments),
            memory=kiln.MemorySpec(size=f"{limits.memory_mib}MiB"),
            disks=[kiln.DiskSpec(id=_DISK, path=process.image, temporary_overlay=process.overlays)],
            # There is no network card, so the programs have no network.
            vsock=kiln.VsockSpec(socket=process.vsock),
            serial=kiln.SerialSpec(output=kiln.SerialOutput.NONE),
            lifecycle=kiln.LifecycleSpec(forkable=True),
        )
    )
    agent = client.agent(_NAME, patience=_BOOT_SECONDS)
    try:
        agent.run(["sh", "-c", f"{guest.warm_up} && sync"], check=True, timeout=_BOOT_SECONDS)
    except subprocess.CalledProcessError as error:
        reason = error.stderr.decode(errors="replace")
        raise RuntimeError(f"the template could not be prepared: {reason!r}") from error
    # A paused guest uses no CPU time. It also writes nothing to its disk, so a fork adds no layer
    # to the disk, which can have at most 16.
    client.pause(_NAME)
