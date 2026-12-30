"""TCP connections to servers in a guest, through the guest agent.

The data travels in messages, and an empty message marks the end of a direction. A lost connection
therefore never looks like the end of the data.
"""

import contextlib
import io
import select
import socket
import threading
from typing import Any

from ._connection import Connection, Deadline
from ._messages import (
    HEADER,
    MAX_CONTENT_SIZE,
    Kind,
    fail,
    message_of,
    read_document,
    receive,
    send_document,
)
from .errors import AgentError, AgentTooOldError, ConnectionLostError

_CLOSE_TIMEOUT = 10
"""The time in seconds for the end of the data to be accepted when a connection is closed."""


class GuestConnection:
    """A connection to a TCP server in a guest, from :meth:`kiln.Agent.connect`.

    It has the most important methods of a :class:`socket.socket`, so :mod:`http.client` can use it.
    One thread can receive while another one sends.

    ``shutdown(socket.SHUT_WR)`` ends the data for the server, which can still respond.
    :meth:`close` ends it as well. If the connection breaks before that, the server gets an error
    instead of the end of the data. Likewise, :meth:`recv` returns no bytes only if the server has
    sent all its data. Otherwise, it raises a :class:`kiln.GuestConnectionResetError` or a
    :class:`kiln.ConnectionLostError`, both of which are a :class:`ConnectionError`.
    """

    def __init__(self, connection: Connection) -> None:
        """Takes over a connection whose request the agent has accepted."""
        self._connection = connection
        self._socket = connection.socket
        self._socket.setblocking(False)
        self._timeout: float | None = None
        self._receiving = threading.Lock()
        self._received = bytearray()
        """The received part of the next message."""
        self._content = memoryview(b"")
        """The rest of the content of the last message."""
        self._has_received_all = False
        self._sending = threading.Lock()
        self._unsent = memoryview(b"")
        """The rest of a message, after a timeout."""
        self._has_sent_all = False
        self._files = 0
        """The number of open file objects of this connection."""
        self._is_closed = False

    def __enter__(self) -> "GuestConnection":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def settimeout(self, timeout: float | None) -> None:
        """Sets the time limit in seconds of each further call. By default, there is none.

        After the time limit, a call raises a :class:`TimeoutError`. No received data is lost.
        """
        self._timeout = timeout

    def gettimeout(self) -> float | None:
        """Returns the time limit in seconds."""
        return self._timeout

    def recv(self, size: int) -> bytes:
        """Receives at most this many bytes, or none if the server has sent all its data."""
        deadline = Deadline(self._timeout)
        with self._receiving:
            while size > 0 and not self._content and not self._has_received_all:
                kind, content = self._receive_message(deadline)
                if kind != Kind.OUTPUT:
                    fail(kind, content)
                self._has_received_all = not content
                self._content = memoryview(content)
            first, self._content = self._content[:size], self._content[size:]
            return bytes(first)

    def recv_into(self, buffer: "bytearray | memoryview", size: int = 0) -> int:
        """Receives bytes into a buffer, and returns their number."""
        view = memoryview(buffer).cast("B")
        content = self.recv(size or len(view))
        view[: len(content)] = content
        return len(content)

    def send(self, content: "bytes | bytearray | memoryview") -> int:
        """Sends a part of the bytes, and returns its size."""
        return self._send(memoryview(content).cast("B"), Deadline(self._timeout))

    def sendall(self, content: "bytes | bytearray | memoryview") -> None:
        """Sends all of the bytes. After an error, a part of them may have been sent."""
        deadline = Deadline(self._timeout)
        view = memoryview(content).cast("B")
        while view:
            view = view[self._send(view, deadline) :]

    def shutdown(self, how: int) -> None:
        """Ends one direction or both, like :meth:`socket.socket.shutdown`."""
        if how != socket.SHUT_RD:
            with self._sending:
                self._end(Deadline(self._timeout))
        if how != socket.SHUT_WR:
            self._socket.shutdown(how)

    def makefile(self, mode: str = "r", buffering: int = -1) -> io.BufferedIOBase:
        """Returns a buffered file object for reading or writing: ``mode`` is "rb" or "wb".

        The connection stays open until its file objects are closed, too.
        """
        if self._is_closed:
            raise OSError("the connection is closed")
        size = buffering if buffering > 0 else io.DEFAULT_BUFFER_SIZE
        match mode:
            case "rb":
                file: io.BufferedIOBase = io.BufferedReader(_File(self), size)
            case "wb":
                file = io.BufferedWriter(_File(self), size)
            case _:
                raise ValueError(f"the mode is {mode!r}, but must be 'rb' or 'wb'")
        self._files += 1
        return file

    def close(self) -> None:
        """Ends the data for the server, and closes the connection.

        This waits up to 10 seconds if the server is slow to accept the data. If another thread is
        sending, the server gets an error instead of the end of the data.
        """
        self._is_closed = True
        self._close_if_unused()

    def _close_file(self) -> None:
        self._files -= 1
        self._close_if_unused()

    def _close_if_unused(self) -> None:
        if not self._is_closed or self._files > 0:
            return
        if self._sending.acquire(blocking=False):
            try:
                with contextlib.suppress(OSError):
                    self._end(Deadline(_CLOSE_TIMEOUT))
            finally:
                self._sending.release()
        self._connection.close()

    def _receive_message(self, deadline: Deadline) -> tuple[int, bytes]:
        """Receives the next message. After a timeout, the next call continues."""
        self._fill(HEADER.size, deadline)
        kind, size = HEADER.unpack_from(self._received)
        if size > MAX_CONTENT_SIZE:
            raise AgentError(f"the message size of {size} bytes exceeds the limit")
        self._fill(HEADER.size + size, deadline)
        content = bytes(self._received[HEADER.size :])
        self._received.clear()
        return kind, content

    def _fill(self, size: int, deadline: Deadline) -> None:
        """Receives until the message has this size."""
        while len(self._received) < size:
            try:
                piece = self._socket.recv(size - len(self._received))
            except BlockingIOError:
                self._wait(select.POLLIN, deadline)
                continue
            except ConnectionResetError as error:
                raise ConnectionLostError(f"the connection ended early: {error}") from error
            if not piece:
                raise ConnectionLostError("the connection to the guest agent ended early")
            self._received += piece

    def _send(self, view: memoryview, deadline: Deadline) -> int:
        with self._sending:
            if self._has_sent_all:
                raise BrokenPipeError("the data for the server has ended")
            # A timeout may have interrupted an earlier message.
            self._flush(deadline)
            piece = view[:MAX_CONTENT_SIZE]
            if not piece:
                return 0
            message = self._unsent = memoryview(message_of(Kind.INPUT, bytes(piece)))
            try:
                self._flush(deadline)
            except TimeoutError:
                if len(self._unsent) == len(message):
                    self._unsent = memoryview(b"")
                    raise
            return len(piece)

    def _end(self, deadline: Deadline) -> None:
        """Ends the data for the server."""
        if not self._has_sent_all:
            self._has_sent_all = True
            self._unsent = memoryview(bytes(self._unsent) + message_of(Kind.INPUT, b""))
        self._flush(deadline)

    def _flush(self, deadline: Deadline) -> None:
        """Sends the rest of a message."""
        while self._unsent:
            try:
                sent = self._socket.send(self._unsent)
            except BlockingIOError:
                self._wait(select.POLLOUT, deadline)
            else:
                self._unsent = self._unsent[sent:]

    def _wait(self, event: int, deadline: Deadline) -> None:
        """Waits until the socket is ready. Both directions can wait at the same time."""
        remaining = deadline.remaining()
        poll = select.poll()
        poll.register(self._socket, event)
        poll.poll(None if remaining is None else remaining * 1000)


class _File(io.RawIOBase):
    """The unbuffered file object of a connection."""

    def __init__(self, connection: GuestConnection) -> None:
        self._connection = connection

    def readable(self) -> bool:
        return True

    def writable(self) -> bool:
        return True

    def readinto(self, buffer: "memoryview") -> int:  # type: ignore[override]
        return self._connection.recv_into(buffer)

    def write(self, content: Any) -> int:
        return self._connection.send(content)

    def close(self) -> None:
        if not self.closed:
            super().close()
            self._connection._close_file()


def connect_to_server(connection: Connection, port: int) -> GuestConnection:
    """Requests a connection to a TCP port, and closes ``connection`` if that fails."""
    try:
        send_document(connection, Kind.REQUEST, {"connect": {"port": port}})
        kind, content = receive(connection)
        if kind != Kind.CONNECTED:
            if kind == Kind.REFUSED and read_document(content).get("reason") == "invalid-request":
                raise AgentTooOldError(
                    "the guest agent is too old: connections to a port require a newer kiln-agent"
                )
            fail(kind, content)
        return GuestConnection(connection)
    except BaseException:
        connection.close()
        raise
