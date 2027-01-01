"""Starts Kiln processes."""

import errno
import os
import secrets
import socket
import subprocess
import sys
import tempfile
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import IO, Any

from ._connection import Deadline
from .client import Client
from .errors import ConnectionLostError, KilnError, LaunchError, NotConnectedError

_INTERVAL = 0.0005
_MAX_LAST_WORDS = 4 << 10

_MAX_SOCKET_PATH = 103 if sys.platform == "darwin" else 107
"""The maximum length of the path of a Unix socket in bytes."""

_RELEASE_PATIENCE = 0.5
"""The time limit in seconds for a killed process to release its socket. The kernel closes the files
of such a process one after another, so Kiln waits for the same time."""

_RELEASE_INTERVAL = 0.02
"""The time in seconds between two checks whether the socket was released. Each one is a connection
that a running process has to accept."""

_ANSWER_PATIENCE = 1.0
"""The time limit in seconds for the answer of a process that listens on the socket."""

_END_PATIENCE = 1.0
"""The time limit in seconds for the end of a process after SIGTERM. Kiln reacts only after its wait
for a socket in use."""

_INVALID_ARGUMENTS = 2
"""The exit code of Kiln for an invalid command line."""


class Process(Client):
    """A Kiln process that this program has started, together with a client for its API.

    A ``with`` statement kills the process and its VM at its end. Otherwise the process ends when
    its VM is deleted, and survives the end of this program.
    """

    def __init__(
        self,
        socket: "str | os.PathLike[str]",
        process: "subprocess.Popen[bytes]",
        *,
        timeout: float | None = None,
        launch_id: str | None = None,
    ) -> None:
        super().__init__(socket, timeout=timeout)
        self._launch_id = launch_id
        self.socket: str = os.fspath(socket)
        """The path of the socket."""
        self.process = process
        """The process."""

    def __enter__(self) -> "Process":
        return self

    def __exit__(self, *_: object) -> None:
        self.kill()

    def kill(self) -> None:
        """Kills the process together with its VM, and waits until the process has ended.

        The ``command`` of the launch can be a wrapper that runs Kiln in another process, such as
        ``sudo`` or a shell script, and that does not pass SIGKILL on. This method then deletes the
        VM over the API, and kills the wrapper if it has not ended after 1 s. A process of Kiln that
        has no VM yet only ends if the wrapper passes SIGTERM on.
        """
        client = Client(self.socket, timeout=_ANSWER_PATIENCE)
        try:
            vm = next(iter(client.vms()), None)
            # Another program can have taken the socket, and its VM must not be deleted.
            is_behind = (
                self._launch_id is not None
                and (vm is None or vm.process.id != self.process.pid)
                and client.version().launch_id == self._launch_id
            )
            if is_behind and vm is None:
                _end(self.process)
            elif is_behind and vm is not None:
                client.delete(vm.name)
                self.process.wait(_END_PATIENCE)
        except (NotConnectedError, ConnectionLostError, subprocess.TimeoutExpired):
            # The process has ended, or the wrapper does not end.
            pass
        except (KilnError, TimeoutError):
            _end(self.process)
        self.process.kill()
        self.process.wait()


@dataclass(frozen=True, kw_only=True)
class Jail:
    """The isolation of the process of a VM.

    A guest that escapes from its VM cannot access the host. The process sees only the files in the
    root directory, and runs as an unprivileged user. All paths in its requests, such as those in a
    :class:`kiln.VmSpec`, are relative to the jail. The caller must place the files of the VM there,
    and make writable files belong to the user. The files are not removed with the VM.
    """

    root: "str | os.PathLike[str]"
    """The directory that becomes the root of the file system."""

    user: int
    """The user ID of the process. Each VM should have its own user, because processes of the same
    user can access each other."""

    group: int | None = None
    """The group ID of the process. The default is the same number as the user ID."""

    socket: str = "/run/api.sock"
    """The path of the API socket in the jail."""

    network_namespace: "str | os.PathLike[str] | None" = None
    """The network namespace to join, such as ``/run/netns/web``. The default is a new, empty
    one."""

    control_group: str | None = None
    """The control group (version 2) to join, such as ``kiln/web``. It is created if it does not
    exist."""

    control_group_limits: Mapping[str, str] = field(default_factory=dict)
    """The limits of the control group by file name, such as ``{"memory.max": "1G"}``."""

    open_files: int | None = None
    """The maximum number of open files of the process."""

    file_size: str | None = None
    """The maximum size of files that the process writes, such as ``10GiB``."""

    def path(self, path: str) -> Path:
        """Converts a path in the jail to a path on the host.

        Do not follow links in the jail after the VM has run. A guest that escaped from its VM can
        have created links to locations outside the jail.
        """
        # As in the jail, the result cannot be outside the root.
        return Path(self.root) / os.path.normpath(f"/{path}").lstrip("/")

    def arguments(self) -> list[str]:
        """Returns the command-line arguments for the jail."""
        # A path that begins with a hyphen would be an option if it were an argument of its own.
        user = str(self.user) if self.group is None else f"{self.user}:{self.group}"
        arguments = ["jail", f"--root={os.fspath(self.root)}", "--user", user]
        arguments += [f"--socket={self.socket}"]
        if self.network_namespace is not None:
            arguments += [f"--network-namespace={os.fspath(self.network_namespace)}"]
        if self.control_group is not None:
            arguments += [f"--cgroup={self.control_group}"]
        for file, limit in self.control_group_limits.items():
            arguments += ["--cgroup-limit", f"{file}={limit}"]
        if self.open_files is not None:
            arguments += ["--open-files", str(self.open_files)]
        if self.file_size is not None:
            arguments += ["--file-size", self.file_size]
        return arguments


def launch(
    socket: "str | os.PathLike[str]",
    *,
    command: Sequence[str] = ("kiln",),
    patience: float = 10,
    timeout: float | None = None,
    **options: Any,
) -> Process:
    """Starts a Kiln process with an API socket, and waits until it accepts connections.

    The standard output receives the output of the guest, unless the spec says otherwise.

    If another process listens on the socket, this waits for up to 500 ms, because a killed process
    can release its socket late. Then it raises a :class:`kiln.LaunchError`.

    The program must have the version of this package or a later one.

    Args:
        socket: The path of the API socket, which Kiln creates.
        command: The program, and arguments that precede those of this function.
        patience: The time limit for the start in seconds. The start normally takes some
            milliseconds.
        timeout: The timeout of the client.
        options: Further arguments for :class:`subprocess.Popen`, such as ``stdout``, ``env`` or
            ``user``. Without ``stderr``, a :class:`kiln.LaunchError` contains the messages of Kiln.

    """
    path = os.fspath(socket)
    arguments = [*command, "serve", f"--socket={path}"]
    return _launch(arguments, path, patience=patience, timeout=timeout, options=options)


def launch_in_jail(
    jail: Jail,
    *,
    command: Sequence[str] = ("kiln",),
    patience: float = 10,
    timeout: float | None = None,
    **options: Any,
) -> Process:
    """Starts a Kiln process in a jail, and waits until its API is available.

    This requires root privileges, which the process drops before it serves the API. The process ID
    stays the same.

    Args:
        jail: The jail.
        command: The program, and arguments that precede those of the jail.
        patience: The time limit for the start in seconds.
        timeout: The timeout of the client.
        options: Further arguments for :class:`subprocess.Popen`, as with :func:`launch`.

    """
    arguments = [*command, *jail.arguments()]
    socket = str(jail.path(jail.socket))
    return _launch(arguments, socket, patience=patience, timeout=timeout, options=options)


def _launch(
    arguments: Sequence[str],
    path: str,
    *,
    patience: float,
    timeout: float | None,
    options: dict[str, Any],
) -> Process:
    # A jail makes the path longer than it is for Kiln, which would then serve without clients.
    size = len(os.fsencode(path))
    if size > _MAX_SOCKET_PATH:
        raise LaunchError(
            f"the socket path of {size} bytes exceeds the limit of {_MAX_SOCKET_PATH}: {path}"
        )
    _wait_until_it_is_free(path)
    # Another process can take the socket in the meantime. The process reports this ID, which a
    # wrapper such as sudo passes on, unlike open files and environment variables.
    launch_id = secrets.token_hex(8)
    arguments = [*arguments, f"--launch-id={launch_id}"]
    # A pipe would break when this program ends before Kiln does.
    with tempfile.TemporaryFile() as messages:
        options.setdefault("stderr", messages)
        try:
            process = subprocess.Popen(arguments, **options)
        except OSError as error:
            raise LaunchError(f"cannot start {arguments[0]}: {error}") from error
        try:
            _wait_until_it_serves(process, path, launch_id, Deadline(patience))
        except BaseException as error:
            _end(process)
            if isinstance(error, TimeoutError):
                raise LaunchError("Kiln did not start in time" + _last_words(messages)) from error
            if isinstance(error, LaunchError):
                raise LaunchError(f"{error}{_last_words(messages)}") from None
            raise
    return Process(path, process, timeout=timeout, launch_id=launch_id)


def _wait_until_it_is_free(path: str) -> None:
    deadline = Deadline(_RELEASE_PATIENCE)
    while _serves(path):
        try:
            deadline.sleep(_RELEASE_INTERVAL)
        except TimeoutError:
            raise LaunchError(f"another process already listens on {path}") from None


def _wait_until_it_serves(
    process: "subprocess.Popen[bytes]", path: str, launch_id: str, deadline: Deadline
) -> None:
    """Waits until this process, which has the launch ID, serves at the socket."""
    interval = _INTERVAL
    is_taken = False
    while (served := _served_launch(path, deadline)) != launch_id:
        if served is not None:
            # This process waits for the socket for a short time, and then ends.
            is_taken, interval = True, _RELEASE_INTERVAL
        if process.poll() is not None:
            if is_taken:
                raise LaunchError(f"another process already listens on {path}")
            code = process.returncode
            advice = (
                ", because it refused its arguments. The program must have the version of this "
                "package or a later one"
            )
            raise LaunchError(
                f"Kiln ended with code {code}{advice if code == _INVALID_ARGUMENTS else ''}"
            )
        deadline.sleep(interval)


def _served_launch(path: str, deadline: Deadline) -> str | None:
    """Returns the launch ID of the process that serves at a socket, or None if there is no process.

    The ID is empty if the process reports none or does not answer in time.
    """
    remaining = deadline.at_most(_ANSWER_PATIENCE).remaining()
    try:
        return Client(path, timeout=remaining).version().launch_id or ""
    except (NotConnectedError, ConnectionLostError):
        # A process that ends closes its connections.
        return None
    except (KilnError, TimeoutError):
        return ""


def _end(process: "subprocess.Popen[bytes]") -> None:
    """Ends a process without a VM.

    A wrapper such as sudo passes SIGTERM on to Kiln, which then removes its socket.
    """
    process.terminate()
    try:
        process.wait(_END_PATIENCE)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def _serves(path: str) -> bool:
    # A process that was killed can leave an unused socket behind.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.setblocking(False)
        try:
            connection.connect(path)
        except OSError as error:
            # Only a process that listens has an accept queue, which is full.
            return error.errno == errno.EAGAIN
    return True


def _last_words(messages: IO[bytes]) -> str:
    messages.seek(0)
    text = messages.read(_MAX_LAST_WORDS).decode(errors="replace").strip()
    return f": {text}" if text else ""
