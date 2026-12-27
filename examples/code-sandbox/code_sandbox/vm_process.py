"""The process of the template, with or without a jail.

All clones share the restrictions of this process: its user, its root directory and its control
group.
"""

import contextlib
import os
import shutil
import time
from collections.abc import Iterator, Sequence
from dataclasses import dataclass
from pathlib import Path

import kiln

from .limits import Limits

_REQUEST_SECONDS = 30
_CONTROL_GROUPS = Path("/sys/fs/cgroup")

# The maximum memory and number of threads of a VM process, in addition to the guest memory.
_OVERHEAD_MIB = 64
_THREADS = 64


@dataclass(frozen=True, kw_only=True)
class Guest:
    """The files that a VM boots from."""

    kernel: Path
    """The kernel."""

    image: Path
    """The root file system, with ``kiln-agent``. No VM writes to it."""

    kernel_arguments: str | None = None
    """Arguments for the kernel in addition to those of Kiln."""

    warm_up: str = "python3 -c 'import json, math, re'"
    """A shell command for the template. The files that it reads are then in the memory of each
    clone."""


@dataclass(frozen=True, kw_only=True)
class VmProcess:
    """A process without a VM, and the paths for the spec of its VM, which may be in a jail."""

    client: kiln.Client
    """The client of the process."""

    kernel: str
    """The path of the kernel."""

    image: str
    """The path of the root file system."""

    overlays: str
    """The path of the directory for the overlays."""

    vsock: str
    """The path of the vsock socket."""


@contextlib.contextmanager
def without_jail(
    command: Sequence[str], directory: Path, overlays: Path, guest: Guest
) -> Iterator[VmProcess]:
    """Starts a process with the rights of this program, and kills it at the end."""
    with kiln.launch(
        directory / "template.sock",
        command=command,
        timeout=_REQUEST_SECONDS,
        # Ctrl-C in a terminal must reach only this service, which then ends the VMs itself.
        start_new_session=True,
    ) as process:
        yield VmProcess(
            client=process,
            kernel=str(guest.kernel.resolve()),
            image=str(guest.image.resolve()),
            overlays=str(overlays),
            vsock=str(directory / "template.vsock"),
        )


@contextlib.contextmanager
def in_jail(
    command: Sequence[str], root: Path, overlays: Path, guest: Guest, limits: Limits, user: int
) -> Iterator[VmProcess]:
    """Starts a process in a jail, and kills it at the end. This requires root privileges."""
    # The process can read these copies, but not write to them.
    for source, copy in (guest.kernel, root / "kernel"), (guest.image, root / "image"):
        shutil.copyfile(source, copy)
        copy.chmod(0o444)
    os.chown(overlays, user, user)
    # The template and its clones.
    processes = limits.runs + 1
    control_group = f"code-sandbox-{os.getpid()}"
    jail = kiln.Jail(
        root=root,
        user=user,
        control_group=control_group,
        control_group_limits={
            "memory.max": f"{processes * (limits.memory_mib + _OVERHEAD_MIB)}M",
            "pids.max": str(processes * _THREADS),
        },
    )
    try:
        with kiln.launch_in_jail(
            jail, command=command, timeout=_REQUEST_SECONDS, start_new_session=True
        ) as process:
            yield VmProcess(
                client=process,
                kernel="/kernel",
                image="/image",
                overlays=f"/{overlays.relative_to(root)}",
                vsock="/run/template.vsock",
            )
    finally:
        _remove_control_group(_CONTROL_GROUPS / control_group)


def _remove_control_group(path: Path) -> None:
    """Removes a control group as soon as its last process has ended."""
    deadline = time.monotonic() + _REQUEST_SECONDS
    while path.exists():
        try:
            path.rmdir()
        except OSError:
            if time.monotonic() > deadline:
                raise
            time.sleep(0.01)
