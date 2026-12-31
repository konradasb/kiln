"""Commands in a guest."""

import contextlib
import threading
from typing import Any, NamedTuple, Protocol

from ._connection import Connection
from ._linux_signals import linux_signal
from ._messages import MAX_CONTENT_SIZE, Kind, fail, read_document, receive, send, send_document
from .errors import AgentError, OutputTooLargeError

_CLOSE_TIMEOUT = 5.0
"""The maximum time in seconds for a write of the output after the end of the connection."""


class Source(Protocol):
    """A file-like object for the input."""

    def read(self, size: int, /) -> bytes:
        """Returns some bytes, or none at the end."""


class Sink(Protocol):
    """A file-like object for the output."""

    def write(self, content: bytes, /) -> Any:
        """Writes all of the bytes."""


class TerminalSize(NamedTuple):
    """The size of a terminal in characters."""

    rows: int
    """The number of lines."""

    columns: int
    """The number of characters in a line."""


class Command:
    """A command that :meth:`kiln.Agent.start` has started.

    A ``with`` statement kills the command at its end if it is still running.
    """

    def __init__(
        self,
        connection: Connection,
        request: dict[str, Any],
        stdin: Source | None,
        stdout: Sink | None,
        stderr: Sink | None,
        max_output: int | None,
    ) -> None:
        self._connection = connection
        self._sinks = {Kind.OUTPUT: stdout, Kind.ERROR_OUTPUT: stderr}
        self._max_output = max_output
        self._sending = threading.Lock()
        self._code: int | None = None
        self._error: BaseException | None = None
        self._input_error: Exception | None = None
        self._ended = threading.Event()
        try:
            send_document(connection, Kind.REQUEST, request)
        except OSError as error:
            connection.close()
            raise AgentError(f"the connection to the agent ended early: {error}") from error
        except BaseException:
            connection.close()
            raise
        try:
            self._receiver = threading.Thread(target=self._receive, daemon=True)
            # The input may never end, so this thread is not joined.
            threading.Thread(target=self._send_input, args=[stdin], daemon=True).start()
            self._receiver.start()
        except BaseException:
            connection.close()
            raise

    def __enter__(self) -> "Command":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def close(self) -> None:
        """Kills the command and all of its processes if it is still running.

        This method waits up to 5 seconds for a write to ``stdout`` or ``stderr``. A write that is
        still blocked then may continue to use the file. A write can also call this method itself.
        """
        # The agent kills the command when the connection is closed.
        self._connection.close()
        # The receiving thread would wait for itself.
        if threading.current_thread() is not self._receiver:
            self._ended.wait(_CLOSE_TIMEOUT)

    @property
    def returncode(self) -> int | None:
        """The exit code, or the negative number in Linux of the signal that killed the command.

        It is None while the command is running.
        """
        return self._code

    def wait(self, timeout: float | None = None) -> int:
        """Waits until the command has ended and all of its output is written.

        Returns the exit code, or the negative number of the signal that killed the command. After
        the timeout, in seconds, it raises a :class:`TimeoutError`, and the command continues to
        run.

        If a read of the input failed, the input of the command ended there. If the command was
        successful nevertheless, this raises the error of the read.
        """
        if not self._ended.wait(timeout):
            raise TimeoutError("the command is still running")
        if self._code is None:
            raise self._error or AgentError("the command was killed")
        if self._code == 0 and self._input_error is not None:
            raise self._input_error
        return self._code

    def send_signal(self, signal: int) -> None:
        """Sends a signal to the command. It has no effect after the end.

        The signal is a member of ``signal.Signals`` or a number in Linux, which can differ from the
        one on this host. A :class:`ValueError` is raised for 0, for real-time signals, and for
        signals that Linux does not have.

        While the command does not read its input, the signal waits behind this input.
        """
        self._control({"signal": linux_signal(signal)})

    def resize(self, size: TerminalSize) -> None:
        """Changes the size of the terminal."""
        self._control({"resize": size._asdict()})

    def _control(self, control: dict[str, Any]) -> None:
        # If this fails, the command has ended, and the receiving thread reports the result.
        with contextlib.suppress(OSError), self._sending:
            send_document(self._connection, Kind.CONTROL, control)

    def _send_input(self, stdin: Source | None) -> None:
        # If the input cannot be sent, the command has ended, and the receiving thread reports the
        # result.
        with contextlib.suppress(OSError):
            while content := self._read_input(stdin):
                # A file-like object can return more than the requested size.
                for start in range(0, len(content), MAX_CONTENT_SIZE):
                    with self._sending:
                        part = content[start : start + MAX_CONTENT_SIZE]
                        send(self._connection, Kind.INPUT, part)
            with self._sending:
                send(self._connection, Kind.INPUT, b"")

    def _read_input(self, stdin: Source | None) -> bytes:
        """Returns the next part of the input, or nothing at its end or after an error."""
        if stdin is None:
            return b""
        try:
            content = stdin.read(MAX_CONTENT_SIZE)
            if isinstance(content, str):
                raise TypeError("the input is a text file instead of a binary file")
            return content
        except Exception as error:
            # The caller may close the file to end the input.
            if not (isinstance(error, ValueError) and getattr(stdin, "closed", False)):
                self._input_error = error
            return b""

    def _receive(self) -> None:
        try:
            self._code = self._pass_output()
        except BaseException as error:
            self._error = error
        finally:
            self._connection.close()
            self._ended.set()

    def _pass_output(self) -> int:
        """Writes the output until the command has ended, and returns the exit code."""
        size = 0
        while True:
            kind, content = receive(self._connection)
            if kind == Kind.ENDED:
                return _code(read_document(content))
            if kind not in (Kind.OUTPUT, Kind.ERROR_OUTPUT):
                fail(kind, content)
            sink = self._sinks[Kind(kind)]
            if sink is None:
                continue
            permitted = content
            if self._max_output is not None:
                permitted = content[: self._max_output - size]
            sink.write(permitted)
            size += len(permitted)
            if len(permitted) < len(content):
                raise OutputTooLargeError(
                    f"the command wrote more than the maximum of {self._max_output} bytes"
                )


def _code(ending: dict[str, Any]) -> int:
    match ending:
        case {"exited": int(code)}:
            return code
        case {"signalled": int(signal)}:
            return -signal
        case _:
            raise AgentError("the guest agent sent an invalid result of the command")
