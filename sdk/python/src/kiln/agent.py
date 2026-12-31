"""A client of the guest agent, which runs commands, copies files and connects to servers."""

import io
import os
import subprocess
from collections.abc import Mapping, Sequence
from typing import Any, Literal, overload

from . import _copies
from ._connection import Connection, Deadline
from .command import Command, Sink, Source, TerminalSize
from .errors import OutputTooLargeError, PortClosedError
from .guest import Vsock, open_port, vsock_at
from .guest_connection import GuestConnection, connect_to_server

_PORT = 1023

_SERVER_INTERVAL = 0.02
"""The delay in seconds before another attempt to connect to a server that does not listen yet."""


MAX_OUTPUT = 16 << 20
"""The default maximum size in bytes of the output that :meth:`Agent.run` keeps in memory.

It is large enough for the output of ordinary commands, and small enough for the memory of a host
that runs many of them.
"""


class Agent:
    """A client of the program ``kiln-agent`` in a guest, which the guest must start itself.

    The guest is not trusted. Its responses can have any content, but they are never written to a
    path that the caller did not specify.
    """

    def __init__(self, vsock: "str | os.PathLike[str]", *, patience: float = 10) -> None:
        """Does not connect yet.

        Args:
            vsock: The socket in ``VsockSpec.socket`` of the VM. For a VM on another host, use
                :meth:`kiln.Client.agent`.
            patience: The time limit in seconds for the agent to start, for example in a guest that
                is still booting. For :meth:`connect`, it includes the start of the server.

        """
        self.vsock: str | None = os.fspath(vsock)
        """The path of the vsock socket, or None if the agent is reached over the API."""
        self.patience = patience
        """The time limit in seconds for the agent to start."""
        self._vsock = vsock_at(vsock)

    @staticmethod
    def _of(vsock: Vsock, patience: float) -> "Agent":
        """Returns a client that uses the API."""
        agent = Agent("", patience=patience)
        agent.vsock = None
        agent._vsock = vsock
        return agent

    def wait_until_ready(self) -> None:
        """Waits until the agent accepts connections."""
        self._connect().close()

    @overload
    def run(
        self,
        command: Sequence[str],
        *,
        input: str | None = None,
        env: Mapping[str, str] | None = None,
        cwd: str | None = None,
        user: str | None = None,
        check: bool = False,
        timeout: float | None = None,
        max_output: int | None = MAX_OUTPUT,
        text: Literal[True],
    ) -> "subprocess.CompletedProcess[str]": ...

    @overload
    def run(
        self,
        command: Sequence[str],
        *,
        input: bytes | None = None,
        env: Mapping[str, str] | None = None,
        cwd: str | None = None,
        user: str | None = None,
        check: bool = False,
        timeout: float | None = None,
        max_output: int | None = MAX_OUTPUT,
        text: Literal[False] = False,
    ) -> "subprocess.CompletedProcess[bytes]": ...

    def run(
        self,
        command: Sequence[str],
        *,
        input: str | bytes | None = None,  # noqa: A002
        env: Mapping[str, str] | None = None,
        cwd: str | None = None,
        user: str | None = None,
        check: bool = False,
        timeout: float | None = None,
        max_output: int | None = MAX_OUTPUT,
        text: bool = False,
    ) -> "subprocess.CompletedProcess[Any]":
        """Runs a command in the guest until it has ended, like :func:`subprocess.run`.

        The result contains the whole output, which is kept in memory. If a signal killed the
        command, ``returncode`` is the negative number of the signal.

        Args:
            command: The program, as a path or a name to look up in ``PATH``, and its arguments.
                Pipes and variables require a shell: ``["sh", "-c", "ls | wc -l"]``.
            input: The standard input.
            env: Environment variables in addition to ``PATH``, ``HOME``, ``USER``, ``LOGNAME`` and
                ``TERM``, which the agent sets.
            cwd: The working directory. The default is the home directory of the user.
            user: The user in the guest: a name or an ID, optionally with a group, such as
                ``1000:1000``. The default is root.
            check: Whether to raise a :class:`subprocess.CalledProcessError` if the command fails.
            timeout: The time limit in seconds. After that, the command is killed, and a
                :class:`subprocess.TimeoutExpired` is raised.
            max_output: The maximum size in bytes of the standard output and the standard error
                together. The default is 16 MiB, and None means no limit. If the command writes
                more, it is killed, and a :class:`kiln.OutputTooLargeError` with the first part of
                the output is raised.
            text: Whether the input and the output are UTF-8 text instead of bytes.

        """
        content = input.encode() if isinstance(input, str) else input
        stdout, stderr = io.BytesIO(), io.BytesIO()
        running = self.start(
            command,
            stdin=None if content is None else io.BytesIO(content),
            stdout=stdout,
            stderr=stderr,
            env=env,
            cwd=cwd,
            user=user,
            max_output=max_output,
        )

        def output(sink: io.BytesIO, errors: str = "strict") -> str | bytes:
            return sink.getvalue().decode(errors=errors) if text else sink.getvalue()

        with running:
            try:
                code = running.wait(timeout)
            except TimeoutError:
                running.close()
                raise subprocess.TimeoutExpired(
                    command, timeout or 0, stdout.getvalue(), stderr.getvalue()
                ) from None
            except OutputTooLargeError as error:
                # The limit can be in the middle of a character.
                error.stdout, error.stderr = output(stdout, "replace"), output(stderr, "replace")
                raise
        if check and code != 0:
            raise subprocess.CalledProcessError(code, command, output(stdout), output(stderr))
        return subprocess.CompletedProcess(command, code, output(stdout), output(stderr))

    def start(
        self,
        command: Sequence[str],
        *,
        stdin: Source | None = None,
        stdout: Sink | None = None,
        stderr: Sink | None = None,
        env: Mapping[str, str] | None = None,
        cwd: str | None = None,
        user: str | None = None,
        terminal: TerminalSize | None = None,
        max_output: int | None = None,
    ) -> Command:
        """Starts a command in the guest, and returns without waiting for its end.

        Threads of this program read the input from a file and write the output to files. Output for
        None is discarded. With a terminal, all output goes to ``stdout``. The other arguments are
        those of :meth:`run`. If the program does not exist, :meth:`Command.wait` raises the error.

        The output is unlimited by default. If a command writes more than ``max_output`` bytes to
        ``stdout`` and ``stderr`` together, it is killed, and :meth:`Command.wait` raises a
        :class:`kiln.OutputTooLargeError`.
        """
        if not command:
            raise ValueError("the command is empty")
        request: dict[str, Any] = {"program": command[0]}
        if len(command) > 1:
            request["arguments"] = list(command[1:])
        if env:
            request["environment"] = dict(env)
        if cwd is not None:
            request["directory"] = cwd
        if user is not None:
            request["user"] = user
        if terminal is not None:
            request["terminal"] = terminal._asdict()
        return Command(self._connect(), {"run": request}, stdin, stdout, stderr, max_output)

    def copy_in(
        self, source: "str | os.PathLike[str]", target: str, *, timeout: float | None = None
    ) -> None:
        """Copies a file or a directory tree into the guest.

        If ``target`` is an existing directory, the copy is created in it, as with ``cp``. Links in
        a directory are copied as links. After an error, a part of the copy may exist.
        """
        with self._connect() as connection:
            connection.deadline = Deadline(timeout)
            _copies.copy_in(connection, os.fspath(source), target)

    def write_file(
        self, path: str, content: str | bytes, *, mode: int = 0o644, timeout: float | None = None
    ) -> None:
        """Writes a file in the guest with this content and these permissions.

        The umask of the guest agent, usually ``0o022``, removes some of the permissions. Text is
        written in UTF-8. An existing file is replaced. The directory must exist. After an error, a
        part of the file may exist. To read a file, :meth:`run` ``cat``.
        """
        data = content.encode() if isinstance(content, str) else content
        with self._connect() as connection:
            connection.deadline = Deadline(timeout)
            _copies.write_file(connection, path, data, mode)

    def copy_out(
        self,
        source: str,
        target: "str | os.PathLike[str]",
        *,
        timeout: float | None = None,
        max_size: int | None = None,
    ) -> None:
        """Copies a file or a directory tree from the guest.

        If ``target`` is an existing directory, the copy is created in it, as with ``cp``. After an
        error, a part of the copy may exist.

        The guest determines the amount of data, which is unlimited by default. ``max_size`` limits
        it in bytes: the content of all files, and 4 KiB for each file, directory and link in a
        copied directory. A larger copy raises a :class:`kiln.CopyTooLargeError`.

        Links in a directory are copied as links, whose targets can be any path. This method itself
        does not follow links out of the copied directory.
        """
        with self._connect() as connection:
            connection.deadline = Deadline(timeout)
            _copies.copy_out(connection, source, os.fspath(target), max_size)

    def connect(self, port: int) -> GuestConnection:
        """Connects to a TCP port on the loopback address of the guest.

        The guest needs no network card, but its loopback interface must be up. This waits until the
        agent is ready and a program listens on the port, up to the time limit ``patience``. It then
        raises a :class:`kiln.PortClosedError`. An older agent causes a
        :class:`kiln.AgentTooOldError`.

        The established connection has no time limit by default. For example, with
        :mod:`http.client`::

            client = http.client.HTTPConnection("localhost")
            client.sock = agent.connect(8080)
            client.request("GET", "/")
        """
        deadline = Deadline(self.patience)
        closed: PortClosedError | None = None
        while True:
            try:
                return connect_to_server(open_port(self._vsock, _PORT, deadline), port)
            except PortClosedError as error:
                closed = error
            except TimeoutError:
                if closed is None:
                    raise
                raise closed from None
            try:
                deadline.sleep(_SERVER_INTERVAL)
            except TimeoutError:
                raise closed from None

    def _connect(self) -> Connection:
        connection = open_port(self._vsock, _PORT, Deadline(self.patience))
        # Later operations have no time limit by default.
        connection.deadline = Deadline(None)
        return connection
